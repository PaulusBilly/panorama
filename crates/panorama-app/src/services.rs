use futures::{StreamExt, channel::mpsc};
use panorama_core::{
    addons::{AddonClient, CatalogRef, CoreAddonTransport, FilmDetails, Kind, ResourceEvent},
    images::{ImageLoader, ImageLoaderOptions, ImageUrl},
    net::{Network, Priority},
    store::{self, Store, StoreError},
    stremio::{
        ContinueItem, CoreChange, CoreSession, Descriptor, EpisodePointer, ResumePoint,
        env::{EnvConfig, PanoramaEnv},
    },
};
use std::sync::Arc;
#[path = "services_explore.rs"]
mod explore;
#[path = "services_search.rs"]
mod search;
use tokio::{
    runtime::{Handle, Runtime},
    sync::Mutex,
    task::JoinHandle,
};

/// Startup failures with a distinct single-instance state.
#[derive(Clone, Debug)]
pub enum StartupError {
    /// Another process owns the store.
    Locked,
    /// A sanitized, retryable startup failure.
    Failed(String),
}

/// Creates the I/O runtime before the first GPUI window.
pub fn runtime() -> Result<Runtime, StartupError> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("panorama-io")
        .enable_all()
        .build()
        .map_err(|_| StartupError::Failed("Could not start Panorama's background services.".into()))
}

/// Shared startup resources, retained across retries.
pub struct ServicesHost {
    /// Executor for every core operation.
    pub runtime: Handle,
    fixtures: bool,
    data_dir: Option<std::path::PathBuf>,
    store: Mutex<Option<Arc<Store>>>,
    /// Opening found the database damaged and replaced it with an empty one.
    storage_reset: std::sync::atomic::AtomicBool,
}

/// Writes that run one at a time, in the order they were asked for.
#[derive(Default)]
pub struct InOrder(std::sync::Mutex<Option<tokio::sync::oneshot::Receiver<()>>>);

impl InOrder {
    /// Starts `write` once every earlier one is over. It runs even if nobody awaits it.
    pub fn spawn<T: Send + 'static>(
        &self,
        runtime: &Handle,
        write: impl Future<Output = T> + Send + 'static,
    ) -> tokio::task::JoinHandle<T> {
        let (done, next) = tokio::sync::oneshot::channel::<()>();
        let earlier = (self.0.lock().unwrap_or_else(|p| p.into_inner())).replace(next);
        runtime.spawn(async move {
            if let Some(earlier) = earlier {
                // Errs once the earlier write drops its end, which is all that is waited for.
                let _ = earlier.await;
            }
            let output = write.await;
            drop(done);
            output
        })
    }
}

/// Live services, or in-process fixtures with no external I/O.
pub struct Services {
    pub(crate) device: crate::device::Current,
    /// How much this computer is asked to do, and what it reports about itself.
    pub performance: crate::performance::Current,
    /// What recent plays did, for the report in Settings. Never written to disk.
    pub reports: crate::playback::report::Reports,
    /// Sends failures to Sentry once the user turns that on.
    pub error_reporting: crate::error_reporting::Reporting,
    pub data_dir: std::path::PathBuf,
    pub discord: Option<panorama_core::discord::DiscordPresence>,
    /// Executor retained by the process host.
    pub runtime: Handle,
    /// Decides which client's requests go first, and how many run while a film plays.
    pub network: Network,
    /// Persisted account session, used only on Tokio.
    pub session: Option<Arc<Mutex<CoreSession>>>,
    /// Cache-first addon client.
    pub addons: Option<AddonClient>,
    /// Decoding and disk image cache.
    pub images: Option<ImageLoader>,
    /// The single store; absent in fixture mode so previews never touch saved preferences.
    pub store: Option<Arc<Store>>,
    /// The store was damaged and Panorama started this run with an empty one.
    pub storage_reset: bool,
    /// Ordered preference writes; present exactly when `store` is.
    pub prefs_writer: Option<crate::playback::prefs::PrefsWriter>,
    /// Serializes settings read-modify-write updates across Settings and the Sources sheet.
    pub(crate) settings_lock: std::sync::Mutex<()>,
    /// The saved settings as last loaded or written, so reading them never touches the store.
    pub(crate) saved_settings: std::sync::RwLock<crate::settings_prefs::Settings>,
    /// Serializes what playback and the UI each remember about a show.
    pub(crate) habits_lock: std::sync::Mutex<()>,
    /// Remembered audio choices, kept in the order they were made.
    pub(crate) habit_writes: InOrder,
    /// The file shared in this window's watch party, for the player to open.
    pub shared: std::sync::Mutex<Option<crate::party::share::Local>>,
    /// The watch party whose host lends what plays, to ask for another link when one runs out.
    pub(crate) lender: std::sync::Mutex<Option<crate::party::lent::Lender>>,
    /// The fixture presence's opt-in file, removed with the services.
    pub fixture_file: Option<FixtureFile>,
    /// Wikidata awards for the film page; absent in fixture mode.
    pub credits: Option<panorama_core::credits::CreditsClient>,
    /// MUBI awards, festivals and festival pages; absent in fixture mode.
    pub mubi: Option<panorama_core::mubi::MubiClient>,
    /// TMDB titles, used once the user saves their own key; absent in fixture mode.
    pub tmdb: Option<panorama_core::tmdb::TmdbClient>,
    /// Letterboxd, IMDb and Rotten Tomatoes scores; absent in fixture mode.
    pub mdblist: Option<panorama_core::mdblist::MdbListClient>,
    /// When intros, recaps and credits play; absent in fixture mode.
    pub skips: Option<panorama_core::skip::SkipClient>,
    /// Trailer lookups for the lift card; absent in fixture mode, which never touches YouTube.
    pub trailers: Option<Arc<panorama_core::trailer::TrailerClient>>,
    /// libmpv for trailer clips, loaded on the first one.
    pub clips: tokio::sync::OnceCell<Option<panorama_mpv::MpvLibrary>>,
}

/// Unix milliseconds now; 0 if the clock reads before 1970.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        })
}

/// A per-run temporary file removed on drop.
pub struct FixtureFile(std::path::PathBuf);

impl FixtureFile {
    /// A unique path in the temp directory (process id and a clock suffix).
    pub fn unique() -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        Self(std::env::temp_dir().join(format!(
            "panorama-fixture-discord-{}-{nanos:x}.json",
            std::process::id()
        )))
    }

    /// The path.
    pub fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for FixtureFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl ServicesHost {
    /// Construct a retryable host without touching disk.
    pub fn new(runtime: Handle, fixtures: bool, data_dir: Option<std::path::PathBuf>) -> Arc<Self> {
        Arc::new(Self {
            runtime,
            fixtures,
            data_dir,
            store: Mutex::new(None),
            storage_reset: Default::default(),
        })
    }

    /// The directory holding the store, its lock and the caches.
    pub fn data_dir(&self) -> Option<std::path::PathBuf> {
        match &self.data_dir {
            Some(dir) => Some(dir.clone()),
            None => store::default_path().and_then(|path| path.parent().map(Into::into)),
        }
    }

    /// Open storage and initialize core services on Tokio and blocking workers.
    pub async fn start(&self) -> Result<Arc<Services>, StartupError> {
        if self.fixtures {
            let fixture_file = FixtureFile::unique();
            crate::ratings::seed(crate::fixtures::ratings());
            return Ok(Arc::new(Services {
                runtime: self.runtime.clone(),
                network: Network::default(),
                data_dir: self.data_dir().unwrap_or_default(),
                // A presence with no IPC paths: the toggle works, nothing connects, and the
                // opt-in lands in a temporary file instead of the user's settings.
                discord: Some(panorama_core::discord::DiscordPresence::new(
                    &self.runtime,
                    fixture_file.path(),
                    vec![],
                    panorama_core::discord::SystemConnector,
                )),
                session: None,
                addons: None,
                images: crate::fixtures::bench_art().and_then(|dir| {
                    ImageLoader::new(ImageLoaderOptions {
                        cache_dir: dir.join("cache"),
                        ..Default::default()
                    })
                    .ok()
                }),
                store: None,
                storage_reset: false,
                device: Default::default(),
                performance: Default::default(),
                reports: Default::default(),
                error_reporting: crate::error_reporting::Reporting::preview(),
                prefs_writer: None,
                settings_lock: Default::default(),
                saved_settings: Default::default(),
                habits_lock: Default::default(),
                habit_writes: Default::default(),
                shared: Default::default(),
                lender: Default::default(),
                fixture_file: Some(fixture_file),
                credits: None,
                mubi: None,
                tmdb: None,
                mdblist: None,
                skips: None,
                trailers: None,
                clips: tokio::sync::OnceCell::new(),
            }));
        }
        let path = self
            .data_dir()
            .map(|dir| dir.join("panorama.db"))
            .ok_or_else(|| {
                StartupError::Failed("Could not locate Panorama's storage directory.".into())
            })?;
        let mut slot = self.store.lock().await;
        if slot.is_none() {
            let store_path = path.clone();
            let (store, outcome) = tokio::task::spawn_blocking(move || Store::open(&store_path))
                .await
                .map_err(|_| StartupError::Failed("Could not open Panorama's storage.".into()))?
                .map_err(|error| match error {
                    StoreError::Locked => StartupError::Locked,
                    _ => StartupError::Failed("Could not open Panorama's storage.".into()),
                })?;
            if matches!(outcome, store::OpenOutcome::RecoveredFromCorruption { .. }) {
                self.storage_reset
                    .store(true, std::sync::atomic::Ordering::Relaxed);
            }
            let store = Arc::new(store);
            PanoramaEnv::install(EnvConfig {
                store: store.clone(),
                api_base: Some(
                    url::Url::parse("https://api.strem.io")
                        .map_err(|_| StartupError::Failed("Could not configure Stremio.".into()))?,
                ),
                runtime: self.runtime.clone(),
            })
            .map_err(|_| StartupError::Failed("Could not initialize Stremio.".into()))?;
            // Catalog and film caches only ever grew, slowing every later launch. Prune once per
            // run, after startup has settled, so it never competes with the first screen.
            let pruning = store.clone();
            self.runtime.spawn(async move {
                tokio::time::sleep(PRUNE_AFTER).await;
                let pruned =
                    tokio::task::spawn_blocking(move || pruning.prune_expired_cache()).await;
                if let Ok(Err(error)) = pruned {
                    crate::debug::log(format!("cache pruning failed: {error}"));
                }
            });
            *slot = Some(store);
        }
        let store = slot
            .as_ref()
            .cloned()
            .ok_or_else(|| StartupError::Failed("Storage is unavailable.".into()))?;
        let session = CoreSession::start()
            .await
            .map_err(|_| StartupError::Failed("Could not restore your Stremio account.".into()))?;
        let addons = AddonClient::new(store.clone(), CoreAddonTransport)
            .await
            .map_err(|_| StartupError::Failed("Could not initialize addons.".into()))?;
        let cache_dir = path
            .parent()
            .ok_or_else(|| StartupError::Failed("Could not locate the image cache.".into()))?
            .join("cache")
            .join("images");
        let images = tokio::task::spawn_blocking(move || {
            ImageLoader::new(ImageLoaderOptions {
                cache_dir,
                max_disk_bytes: 512 * 1024 * 1024,
                ..Default::default()
            })
        })
        .await
        .map_err(|_| StartupError::Failed("Could not initialize the image cache.".into()))?
        .map_err(|_| StartupError::Failed("Could not initialize the image cache.".into()))?;
        let data_dir = path
            .parent()
            .ok_or_else(|| StartupError::Failed("Could not locate playback storage.".into()))?
            .to_path_buf();
        let discord = panorama_core::discord::DiscordPresence::new(
            &self.runtime,
            data_dir.join("discord-presence.json"),
            panorama_core::discord::discord_paths(
                panorama_core::discord::Platform::current(),
                |key| std::env::var(key).ok(),
            ),
            panorama_core::discord::SystemConnector,
        );
        let device_store = store.clone();
        let runtime = self.runtime.clone();
        let (settings, performance, error_reporting) = tokio::task::spawn_blocking(move || {
            let settings = crate::settings_prefs::Settings::load(&device_store);
            let performance =
                crate::performance::Current::new(settings.performance, settings.hardware);
            let fallback = store::Key::pref(crate::performance::FALLBACK_KEY)
                .ok()
                .and_then(|key| device_store.get(&key).ok().flatten());
            performance.restore_fallback(fallback.as_deref());
            let reporting = crate::error_reporting::Reporting::start(
                runtime,
                &device_store,
                performance.clone(),
            );
            (settings, performance, reporting)
        })
        .await
        .unwrap_or_default();
        let network = Network::default();
        let visible = network.class(Priority::Visible);
        let guesses = network.class(Priority::Speculative);
        Ok(Arc::new(Services {
            device: crate::device::Current::new(settings.device),
            performance,
            reports: crate::playback::report::Reports::new(error_reporting.clone()),
            error_reporting,
            data_dir,
            discord: Some(discord),
            runtime: self.runtime.clone(),
            network: network.clone(),
            session: Some(Arc::new(Mutex::new(session))),
            addons: Some(addons.at(visible.clone())),
            images: Some(images.on(network)),
            prefs_writer: Some(
                crate::playback::prefs::PrefsWriter::spawn(&self.runtime, store.clone()).0,
            ),
            settings_lock: Default::default(),
            saved_settings: std::sync::RwLock::new(settings),
            habits_lock: Default::default(),
            habit_writes: Default::default(),
            store: Some(store),
            storage_reset: self
                .storage_reset
                .load(std::sync::atomic::Ordering::Relaxed),
            shared: Default::default(),
            lender: Default::default(),
            fixture_file: None,
            credits: panorama_core::credits::CreditsClient::new()
                .ok()
                .map(|client| client.at(visible.clone())),
            mubi: panorama_core::mubi::MubiClient::new()
                .ok()
                .map(|client| client.at(visible.clone())),
            tmdb: panorama_core::tmdb::TmdbClient::new()
                .ok()
                .map(|client| client.at(visible.clone())),
            mdblist: panorama_core::mdblist::MdbListClient::new()
                .ok()
                .map(|client| client.at(visible)),
            skips: panorama_core::skip::SkipClient::new()
                .ok()
                .map(|client| client.at(guesses.clone())),
            trailers: panorama_core::trailer::TrailerClient::new()
                .ok()
                .map(|client| Arc::new(client.at(guesses))),
            clips: tokio::sync::OnceCell::new(),
        }))
    }
}

/// How long a title's ratings are reused. MDBList allows keeping one for up to seven days.
pub(crate) const RATING_FRESH: std::time::Duration =
    std::time::Duration::from_secs(3 * 24 * 60 * 60);

/// Screen-facing page including its paging cursor.
#[derive(Clone)]
pub struct CatalogPage {
    /// Film cards in source order.
    pub films: Arc<[FilmDetails]>,
    /// Actual source; fixture pages have no addon source.
    pub source: Option<CatalogRef>,
    /// Next raw source offset.
    pub skip: usize,
    /// Whether another page is available.
    pub has_more: bool,
}

/// A Tokio job whose owner cancels it by dropping the bridge.
pub struct Job<T>(pub JoinHandle<T>);
impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Services {
    /// A film's trailer at its best quality, with the runtime that plays it; `None` when there
    /// is no trailer, YouTube refuses, or libmpv is missing.
    pub fn trailer(
        self: &Arc<Self>,
        kind: Kind,
        id: String,
    ) -> Job<Option<(panorama_core::trailer::Trailer, panorama_mpv::MpvLibrary)>> {
        let services = self.clone();
        Job(self.runtime.spawn(async move {
            let trailers = services.trailers.as_ref()?;
            let playlist = trailers.clip(kind.stremio(), &id).await.ok()?;
            let library = services
                .clips
                .get_or_init(|| async {
                    tokio::task::spawn_blocking(|| crate::playback::runtime::load().ok())
                        .await
                        .ok()
                        .flatten()
                })
                .await
                .clone()?;
            Some((playlist, library))
        }))
    }

    /// Bridge cache-first catalog events without polling core on GPUI.
    pub fn catalog(
        self: &Arc<Self>,
        addons: Arc<[Descriptor]>,
        remembered: Option<CatalogRef>,
        next: Option<(CatalogRef, usize)>,
        fixture_next: bool,
    ) -> (Job<()>, mpsc::UnboundedReceiver<ResourceEvent<CatalogPage>>) {
        let (sender, receiver) = mpsc::unbounded();
        let services = self.clone();
        let job = self.runtime.spawn(async move {
            let Some(client) = &services.addons else {
                let catalogs = crate::addons_screen::fixture::catalogs();
                let chosen = remembered
                    .and_then(|chosen| {
                        catalogs
                            .iter()
                            .position(|catalog| catalog.catalog_id == chosen.catalog_id)
                    })
                    .unwrap_or(0);
                let mut films = crate::fixtures::films();
                films.rotate_left(chosen);
                if fixture_next {
                    for (index, film) in films.iter_mut().enumerate() {
                        film.id = format!("{}-next-{index}", film.id);
                    }
                }
                let _ = sender.unbounded_send(ResourceEvent::Fresh(CatalogPage {
                    skip: if fixture_next { 18 } else { 9 },
                    films: films.into(),
                    source: catalogs.get(chosen).cloned(),
                    has_more: !fixture_next,
                }));
                return;
            };
            let mut stream = match next {
                Some((source, skip)) => client.catalog_next(&addons, source, skip),
                None => {
                    let remembered = match (remembered, &services.session) {
                        (Some(chosen), _) => Some(chosen),
                        (None, Some(session)) if !addons.is_empty() => {
                            session.lock().await.home_catalog().await.ok().flatten()
                        }
                        _ => None,
                    };
                    client.catalog(&addons, remembered)
                }
            };
            while let Some(event) = stream.next().await {
                let event = match event {
                    ResourceEvent::CacheHit(page) => ResourceEvent::CacheHit(CatalogPage {
                        films: page.items.into(),
                        source: Some(page.catalog),
                        skip: page.next_skip,
                        has_more: page.has_more,
                    }),
                    ResourceEvent::Fresh(page) => ResourceEvent::Fresh(CatalogPage {
                        films: page.items.into(),
                        source: Some(page.catalog),
                        skip: page.next_skip,
                        has_more: page.has_more,
                    }),
                    ResourceEvent::Failed(kind) => ResourceEvent::Failed(kind),
                };
                if sender.unbounded_send(event).is_err() {
                    break;
                }
            }
        });
        (Job(job), receiver)
    }

    /// Films in progress: a snapshot on start, then again on every library or profile change.
    /// Fixtures send their list once.
    pub fn continue_watching(
        self: &Arc<Self>,
    ) -> (Job<()>, mpsc::UnboundedReceiver<Vec<ContinueItem>>) {
        let (sender, receiver) = mpsc::unbounded();
        let services = self.clone();
        let job = self.runtime.spawn(async move {
            let Some(session) = services.session.clone() else {
                let _ = sender.unbounded_send(crate::fixtures::continue_items());
                return;
            };
            let mut events = session.lock().await.subscribe();
            loop {
                let items = session.lock().await.continue_watching();
                if sender.unbounded_send(items).is_err() {
                    break;
                }
                if !wait_for_library_change(&mut events).await {
                    break;
                }
            }
        });
        (Job(job), receiver)
    }

    /// Addon details for one film, using the session's installed addons. Fixtures answer from
    /// `fixtures::details`.
    pub fn details(
        self: &Arc<Self>,
        kind: Kind,
        id: String,
    ) -> (Job<()>, mpsc::UnboundedReceiver<ResourceEvent<FilmDetails>>) {
        self.details_as(Priority::Visible, kind, id)
    }

    /// [`Self::details`] from the addons themselves, for when what is saved won't do.
    pub fn details_anew(
        self: &Arc<Self>,
        priority: Priority,
        kind: Kind,
        id: String,
    ) -> (Job<()>, mpsc::UnboundedReceiver<ResourceEvent<FilmDetails>>) {
        self.details_with(priority, kind, id, false)
    }

    /// [`Self::details`] at another priority. Recent ones come from the store alone.
    pub fn details_as(
        self: &Arc<Self>,
        priority: Priority,
        kind: Kind,
        id: String,
    ) -> (Job<()>, mpsc::UnboundedReceiver<ResourceEvent<FilmDetails>>) {
        self.details_with(priority, kind, id, true)
    }

    fn details_with(
        self: &Arc<Self>,
        priority: Priority,
        kind: Kind,
        id: String,
        reuse: bool,
    ) -> (Job<()>, mpsc::UnboundedReceiver<ResourceEvent<FilmDetails>>) {
        let (sender, receiver) = mpsc::unbounded();
        let services = self.clone();
        let class = self.network.class(priority);
        let job = self.runtime.spawn(async move {
            let (Some(client), Some(session)) = (&services.addons, &services.session) else {
                let event = crate::fixtures::details(&id).map_or(
                    ResourceEvent::Failed(panorama_core::addons::FailureKind::InvalidInput),
                    ResourceEvent::Fresh,
                );
                let _ = sender.unbounded_send(event);
                return;
            };
            let addons = session.lock().await.installed_addons();
            let mut client = client.at(class);
            if reuse {
                client = client.reusing();
            }
            let mut events = client.details(&addons, kind, &id, None);
            while let Some(event) = events.next().await {
                if sender.unbounded_send(event).is_err() {
                    break;
                }
            }
        });
        (Job(job), receiver)
    }

    /// Bring a film's backdrop, for a page `banner` pixels wide, and its logo into the disk
    /// cache. The page then decodes the cached originals at its own size.
    pub fn warm_artwork(self: &Arc<Self>, film: &FilmDetails, banner: u32) -> Job<()> {
        let loader = self.images.clone();
        let mut art = crate::artwork::askable(&film.id, self)
            .then(|| self.artwork(Priority::Speculative, film.kind, film.id.clone()));
        let film = film.clone();
        Job(self.runtime.spawn(async move {
            let art = match &mut art {
                Some(art) => (&mut art.0).await.ok().flatten().flatten(),
                None => None,
            };
            let still = crate::artwork::stills(art.as_ref(), [Some(&film)]).next();
            let wanted = |url: Option<&url::Url>, width| {
                let url = ImageUrl::parse(url?.as_str()).ok()?;
                Some((url.sized_for(width), width))
            };
            let wanted = [
                wanted(still.map(|(url, _)| url), banner),
                wanted(film.logo.as_ref(), 768),
            ];
            if let Some(loader) = loader {
                let wanted = wanted.iter().flatten();
                futures::future::join_all(wanted.map(|(url, width)| loader.warm(url, *width)))
                    .await;
            }
        }))
    }

    /// What this computer plays well, under the output the user chose.
    pub fn taste(&self) -> crate::performance::Taste {
        let output = crate::playback::prefs::load(self.store.as_deref()).output;
        crate::performance::Taste {
            sources: self.settings().sources,
            ..self.performance.taste(output.video)
        }
    }

    /// The source `video_id` last played from, kept in the local store. An earlier version also
    /// kept links lent for a party, which carry someone else's account: those are deleted.
    pub fn last_source(&self, video_id: &str) -> Option<crate::playback::selection::LastSource> {
        let key = panorama_core::store::Key::last_source(video_id).ok()?;
        let store = self.store.as_ref()?;
        let bytes = store.get(&key).ok()??;
        let source: crate::playback::selection::LastSource = serde_json::from_slice(&bytes).ok()?;
        if source.is_party_only() {
            let _ = store.remove_if(&key, &bytes);
            return None;
        }
        Some(source)
    }

    /// Keep the source `video_id` is playing from, for the next resume.
    pub fn remember_source(&self, video_id: &str, source: &crate::playback::selection::LastSource) {
        if let (Some(store), Ok(key), Ok(bytes)) = (
            &self.store,
            panorama_core::store::Key::last_source(video_id),
            serde_json::to_vec(source),
        ) {
            let _ = store.set(&key, &bytes);
        }
    }

    /// Films whose pages were opened lately, newest first. Kept as a core bucket so signing
    /// out clears it.
    pub fn recent_films(&self) -> Vec<panorama_core::addons::FilmDetails> {
        let Some(bytes) = (|| {
            let key = panorama_core::store::Key::core(RECENT_FILMS_KEY).ok()?;
            self.store.as_ref()?.get(&key).ok()?
        })() else {
            return Vec::new();
        };
        serde_json::from_slice(&bytes).unwrap_or_default()
    }

    /// Move `film` to the front of the recent films.
    pub fn remember_film(&self, film: &panorama_core::addons::FilmDetails) {
        let Some(store) = &self.store else {
            return;
        };
        let recent = push_recent(self.recent_films(), film);
        if let (Ok(key), Ok(bytes)) = (
            panorama_core::store::Key::core(RECENT_FILMS_KEY),
            serde_json::to_vec(&recent),
        ) {
            let _ = store.set(&key, &bytes);
        }
    }

    /// The user's TMDB key, stored locally under `pref:tmdbKey` and never logged.
    pub fn tmdb_key(&self) -> Option<String> {
        self.saved_key("tmdbKey")
    }

    /// The user's MDBList key, stored locally under `pref:mdblistKey` and never logged.
    pub fn mdblist_key(&self) -> Option<String> {
        self.saved_key("mdblistKey")
    }

    fn saved_key(&self, name: &str) -> Option<String> {
        let key = panorama_core::store::Key::pref(name).ok()?;
        let bytes = self.store.as_ref()?.get(&key).ok()??;
        String::from_utf8(bytes).ok().filter(|key| !key.is_empty())
    }

    /// The key rating lookups use: the user's own when saved, else Panorama's, which the invite
    /// service adds.
    pub fn mdblist_access(&self) -> panorama_core::mdblist::MdbListAccess {
        self.mdblist_key().map_or(
            panorama_core::mdblist::MdbListAccess::Shared,
            panorama_core::mdblist::MdbListAccess::Own,
        )
    }

    /// The key TMDB calls use: the user's own when saved, else Panorama's, which the invite
    /// service adds.
    pub fn tmdb_access(&self) -> panorama_core::tmdb::TmdbAccess {
        self.tmdb_key().map_or(
            panorama_core::tmdb::TmdbAccess::Shared,
            panorama_core::tmdb::TmdbAccess::Own,
        )
    }

    /// A series' episodes from TMDB, for [`panorama_core::tmdb::enrich`]. A cached answer that
    /// has every season comes back at once and, unless [`panorama_core::tmdb::settled`] against
    /// what the addon listed, is refreshed behind it, so a newly aired episode shows on the next
    /// visit; a series TMDB does not know, or an id it cannot look up, gives `None`.
    pub fn tmdb_episodes(
        self: &Arc<Self>,
        id: String,
        seasons: Vec<u32>,
        addon: Vec<panorama_core::addons::Episode>,
    ) -> Job<Option<Vec<panorama_core::tmdb::TmdbEpisode>>> {
        let services = self.clone();
        Job(self.runtime.spawn(async move {
            let (tmdb, access) = (services.tmdb.clone()?, services.tmdb_access());
            let key = panorama_core::store::Key::tmdb_episodes(&id).ok();
            let store = services.store.clone();
            let asked = seasons.clone();
            let cached = store
                .as_ref()
                .zip(key.as_ref())
                .and_then(|(store, key)| store.get_entry(key).ok().flatten())
                .and_then(|entry| {
                    let saved = serde_json::from_slice::<Option<Vec<_>>>(&entry.value).ok()?;
                    Some((saved, now_ms() - entry.updated_at))
                });
            let fetch = async move {
                let episodes = tmdb.episodes(&access, &id, &seasons).await.ok()?;
                if let (Some(store), Some(key), Ok(bytes)) =
                    (&store, &key, serde_json::to_vec(&episodes))
                {
                    let _ = store.set(key, &bytes);
                }
                episodes
            };
            match cached {
                Some((cached, age)) if panorama_core::tmdb::covers(cached.as_deref(), &asked) => {
                    let today = panorama_core::addons::today();
                    let saved = cached.as_deref();
                    if !panorama_core::tmdb::settled(saved, age, &asked, &addon, &today) {
                        services.runtime.spawn(fetch);
                    }
                    cached
                }
                // A season new since then is worth the wait, unless TMDB can't be asked.
                Some((cached, _)) => fetch.await.or(cached),
                None => fetch.await,
            }
        }))
    }

    /// A title's TMDB artwork, kept in the local store: `Some(None)` when TMDB has none for it,
    /// `None` when it could not be asked.
    pub fn artwork(
        self: &Arc<Self>,
        priority: Priority,
        kind: Kind,
        id: String,
    ) -> Job<Option<Option<panorama_core::tmdb::Artwork>>> {
        let services = self.clone();
        let class = self.network.class(priority);
        Job(self.runtime.spawn(async move {
            let tmdb = services.tmdb.as_ref()?;
            let key = panorama_core::store::Key::tmdb_artwork(kind.stremio(), &id).ok();
            let kept = services.store.as_ref().zip(key.as_ref());
            if let Some(cached) = kept
                .and_then(|(store, key)| store.get(key).ok().flatten())
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            {
                return Some(cached);
            }
            let found = tmdb
                .at(class)
                .artwork(&services.tmdb_access(), kind, &id)
                .await
                .ok()?;
            if let (Some((store, key)), Ok(bytes)) = (kept, serde_json::to_vec(&found)) {
                let _ = store.set(key, &bytes);
            }
            Some(found)
        }))
    }

    /// Include empty scores for confirmed misses. Omitted titles need another attempt.
    /// `candidates` are only asked about in the spare room of a request `titles` need.
    pub fn ratings(
        self: &Arc<Self>,
        titles: Vec<crate::ratings::RatingKey>,
        candidates: Vec<crate::ratings::RatingKey>,
    ) -> Job<Option<crate::ratings::Answers>> {
        let services = self.clone();
        Job(self.runtime.spawn(async move {
            let (client, access) = (services.mdblist.as_ref()?, services.mdblist_access());
            let store = services.store.as_ref();
            let oldest = now_ms() - RATING_FRESH.as_millis() as i64;
            let mut found = std::collections::HashMap::new();
            let mut missing = std::collections::HashMap::<Kind, Vec<String>>::new();
            let local = |kind: Kind, id: &str| {
                panorama_core::store::Key::ratings(kind.stremio(), id)
                    .ok()
                    .zip(store)
                    .and_then(|(key, store)| store.get_entry(&key).ok().flatten())
                    .filter(|entry| entry.updated_at > oldest)
                    .and_then(|entry| {
                        serde_json::from_slice::<Option<panorama_core::mdblist::Scores>>(
                            &entry.value,
                        )
                        .ok()
                        .map(|scores| (scores.unwrap_or_default(), entry.updated_at))
                    })
            };
            for (kind, id) in titles {
                match local(kind, &id) {
                    Some(kept) => {
                        found.insert((kind, id), kept);
                    }
                    None => missing.entry(kind).or_default().push(id),
                }
            }
            let mut spare = vec![];
            for (kind, id) in candidates {
                match local(kind, &id) {
                    Some(kept) => {
                        found.insert((kind, id), kept);
                    }
                    None => spare.push((kind, id)),
                }
            }
            for (kind, mut ids) in missing {
                let filled = crate::ratings::fill(kind, &ids, &spare);
                ids.extend(filled);
                let Ok(answer) = client.scores(&access, kind, &ids).await else {
                    break;
                };
                if services.mdblist_access() != access {
                    break;
                }
                for id in ids {
                    let scores = answer.get(&id).copied();
                    if let (Ok(key), Some(store), Ok(bytes)) = (
                        panorama_core::store::Key::ratings(kind.stremio(), &id),
                        store,
                        serde_json::to_vec(&scores),
                    ) {
                        let _ = store.set(&key, &bytes);
                    }
                    found.insert((kind, id), (scores.unwrap_or_default(), now_ms()));
                }
            }
            Some(found)
        }))
    }

    /// The parts of `title` viewers have timed, for a file `duration` seconds long.
    pub fn skips(
        self: &Arc<Self>,
        title: panorama_core::skip::SkipTitle,
        duration: f64,
    ) -> Job<Vec<panorama_core::skip::SkipSegment>> {
        let services = self.clone();
        Job(self.runtime.spawn(async move {
            match &services.skips {
                Some(client) => {
                    let store = services.store.as_deref();
                    client.segments(store, &title, duration).await
                }
                None => vec![],
            }
        }))
    }

    /// Check a key with MDBList, then keep it; `None` forgets the saved key.
    pub fn set_mdblist_key(
        self: &Arc<Self>,
        value: Option<String>,
    ) -> Job<Result<(), panorama_core::mdblist::MdbListError>> {
        use panorama_core::mdblist::MdbListError;
        let (mdblist, store) = (self.mdblist.clone(), self.store.clone());
        Job(self.runtime.spawn(async move {
            let store = store.ok_or(MdbListError::Invalid)?;
            let key =
                panorama_core::store::Key::pref("mdblistKey").map_err(|_| MdbListError::Invalid)?;
            match value {
                Some(value) => {
                    mdblist.ok_or(MdbListError::Network)?.check(&value).await?;
                    store.set(&key, value.trim().as_bytes())
                }
                None => store.remove(&key),
            }
            .map_err(|_| MdbListError::Invalid)
        }))
    }

    /// Check a key with TMDB, then keep it; `None` forgets the saved key.
    pub fn set_tmdb_key(
        self: &Arc<Self>,
        value: Option<String>,
    ) -> Job<Result<(), panorama_core::tmdb::TmdbError>> {
        use panorama_core::tmdb::TmdbError;
        let (tmdb, store) = (self.tmdb.clone(), self.store.clone());
        Job(self.runtime.spawn(async move {
            let store = store.ok_or(TmdbError::Invalid)?;
            let key = panorama_core::store::Key::pref("tmdbKey").map_err(|_| TmdbError::Invalid)?;
            match value.map(|value| value.trim().to_owned()) {
                Some(value) => {
                    tmdb.ok_or(TmdbError::Network)?.check(&value).await?;
                    store.set(&key, value.as_bytes())
                }
                None => store.remove(&key),
            }
            .map_err(|_| TmdbError::Invalid)
        }))
    }

    /// A film's titles: TMDB's English title and the original (romanized when it can be), or
    /// when TMDB doesn't know the film, only a foreign title from Wikidata, skipped when the
    /// addon already `knows` it. Answers, even none, are kept; network failures retry next visit.
    pub fn titles(
        self: &Arc<Self>,
        kind: Kind,
        id: String,
        knows: bool,
    ) -> Job<Option<panorama_core::tmdb::Titles>> {
        self.titles_as(Priority::Visible, kind, id, knows)
    }

    /// [`Self::titles`] at another priority.
    pub fn titles_as(
        self: &Arc<Self>,
        priority: Priority,
        kind: Kind,
        id: String,
        knows: bool,
    ) -> Job<Option<panorama_core::tmdb::Titles>> {
        let services = self.clone();
        let class = self.network.class(priority);
        Job(self.runtime.spawn(async move {
            let store = services.store.clone();
            let cached = |key: Option<&panorama_core::store::Key>| {
                store
                    .as_ref()
                    .zip(key)
                    .and_then(|(store, key)| store.get(key).ok().flatten())
            };
            let keep = |key: Option<&panorama_core::store::Key>, bytes: Vec<u8>| {
                if let (Some(store), Some(key)) = (&store, key) {
                    let _ = store.set(key, &bytes);
                }
            };
            if let Some(tmdb) = &services.tmdb {
                let key = panorama_core::store::Key::tmdb_titles(kind.stremio(), &id).ok();
                let titles = match cached(key.as_ref())
                    .and_then(|bytes| serde_json::from_slice::<Option<_>>(&bytes).ok())
                {
                    Some(titles) => titles,
                    None => {
                        let titles = tmdb
                            .at(class.clone())
                            .titles(&services.tmdb_access(), kind, &id)
                            .await;
                        if let Ok(titles) = &titles
                            && let Ok(bytes) = serde_json::to_vec(titles)
                        {
                            keep(key.as_ref(), bytes);
                        }
                        titles.ok().flatten()
                    }
                };
                // A film TMDB does not know, cached or fresh, falls through to Wikidata.
                if titles.is_some() {
                    return titles;
                }
            }
            let wikidata = services.credits.clone().filter(|_| !knows)?;
            let key = panorama_core::store::Key::original_title(kind.stremio(), &id).ok();
            let original = match cached(key.as_ref())
                .and_then(|bytes| serde_json::from_slice::<Option<String>>(&bytes).ok())
            {
                Some(title) => title,
                None => {
                    let title = wikidata.at(class).original_title(&id).await;
                    if let Ok(title) = &title
                        && let Ok(bytes) = serde_json::to_vec(title)
                    {
                        keep(key.as_ref(), bytes);
                    }
                    title.ok().flatten()
                }
            };
            original.map(|original| panorama_core::tmdb::Titles {
                english: String::new(),
                original: Some(original),
                directors: vec![],
                country: None,
            })
        }))
    }

    /// The addon transport that supplied a film's cached metadata, for the playback target.
    pub async fn metadata_base(&self, kind: Kind, id: &str) -> Option<url::Url> {
        let (client, session) = (self.addons.as_ref()?, self.session.as_ref()?);
        let addons = session.lock().await.installed_addons();
        client.metadata_base(&addons, kind, id).await
    }

    /// Whether a title is saved and where to resume it, now and after every library change.
    /// Sends nothing without a session.
    pub fn library_flags(
        self: &Arc<Self>,
        id: String,
    ) -> (Job<()>, mpsc::UnboundedReceiver<LibraryFlags>) {
        let (sender, receiver) = mpsc::unbounded();
        let session = self.session.clone();
        let job = self.runtime.spawn(async move {
            let Some(session) = session else {
                return;
            };
            let mut events = session.lock().await.subscribe();
            loop {
                let flags = {
                    let session = session.lock().await;
                    LibraryFlags {
                        saved: session.in_library(&id),
                        resume: session.resume(&id),
                        pointer: session.episode_pointer(&id),
                    }
                };
                if sender.unbounded_send(flags).is_err() {
                    break;
                }
                if !wait_for_library_change(&mut events).await {
                    break;
                }
            }
        });
        (Job(job), receiver)
    }
}

/// Waits for the next change that can alter library state; false once the session is gone.
async fn wait_for_library_change(
    events: &mut tokio::sync::broadcast::Receiver<CoreChange>,
) -> bool {
    use tokio::sync::broadcast::error::RecvError;
    loop {
        match events.recv().await {
            Ok(CoreChange::LibraryChanged | CoreChange::ProfileChanged)
            | Err(RecvError::Lagged(_)) => return true,
            Err(RecvError::Closed) => return false,
            _ => {}
        }
    }
}

/// How long after startup the storage cache is pruned.
const PRUNE_AFTER: std::time::Duration = std::time::Duration::from_secs(10);
const RECENT_FILMS_KEY: &str = "panoramaRecentFilms";
const RECENT_FILMS: usize = 8;

/// What the account knows of a title, for its page.
pub struct LibraryFlags {
    pub saved: bool,
    /// Only a position worth resuming.
    pub resume: Option<ResumePoint>,
    /// The episode a show stands at, wherever in it.
    pub pointer: Option<EpisodePointer>,
}

/// `film` first, without its episodes, then the rest minus any earlier copy, capped.
fn push_recent(
    mut recent: Vec<panorama_core::addons::FilmDetails>,
    film: &panorama_core::addons::FilmDetails,
) -> Vec<panorama_core::addons::FilmDetails> {
    // A film and a show can share an id.
    recent.retain(|seen| (seen.kind, &seen.id) != (film.kind, &film.id));
    let mut film = film.clone();
    film.episodes = Default::default();
    recent.insert(0, film);
    recent.truncate(RECENT_FILMS);
    recent
}

#[cfg(test)]
mod recent_tests {
    use super::*;

    #[test]
    fn a_reopened_film_moves_to_the_front_and_the_list_stays_capped() {
        let film = |id: &str| panorama_core::addons::FilmDetails {
            id: id.into(),
            ..crate::fixtures::films()[0].clone()
        };
        let mut recent = Vec::new();
        for id in 0..10 {
            recent = push_recent(recent, &film(&id.to_string()));
        }
        assert_eq!(recent.len(), RECENT_FILMS);
        assert_eq!(recent[0].id, "9");
        let show = panorama_core::addons::FilmDetails {
            kind: Kind::Series,
            ..film("5")
        };
        let both = push_recent(push_recent(vec![], &film("5")), &show);
        assert_eq!(both.len(), 2, "a show with a film's id is another title");
        recent = push_recent(recent, &film("5"));
        let ids: Vec<_> = recent.iter().map(|film| film.id.as_str()).collect();
        assert_eq!(ids, ["5", "9", "8", "7", "6", "4", "3", "2"]);
    }
}

#[cfg(test)]
mod in_order_tests {
    use super::InOrder;

    #[tokio::test]
    async fn a_slow_write_still_lands_before_the_ones_asked_after_it() {
        let order = InOrder::default();
        let runtime = tokio::runtime::Handle::current();
        let written = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (release, held) = tokio::sync::oneshot::channel::<()>();
        let first = written.clone();
        let first = order.spawn(&runtime, async move {
            let _ = held.await;
            first.lock().unwrap().push(1);
        });
        let second = written.clone();
        let second = order.spawn(&runtime, async move { second.lock().unwrap().push(2) });
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert!(written.lock().unwrap().is_empty());
        release.send(()).unwrap();
        first.await.unwrap();
        second.await.unwrap();
        assert_eq!(*written.lock().unwrap(), [1, 2]);
    }
}
