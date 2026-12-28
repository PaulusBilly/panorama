use crate::{
    addons_screen::model::{CatalogGroup, NAME_CAP, catalog_groups, display_text},
    catalog_switcher::{flatten, reconcile},
    services::{CatalogPage, Job, Services, ServicesHost, StartupError},
};
use futures::{StreamExt, channel::mpsc};
use gpui::{AppContext, Context, Task};
use panorama_core::{
    addons::{CatalogRef, FailureKind, Health, Kind, ResourceEvent},
    stremio::{CoreChange, CoreErrorKind, Descriptor},
};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

/// The account state presented to native screens.
#[derive(Clone, Default, PartialEq, Eq)]
pub enum Account {
    /// No authenticated account.
    #[default]
    SignedOut,
    /// Sign-in is running on Tokio.
    Authenticating,
    /// Authenticated account, with display email only.
    SignedIn(String),
    /// Sanitized sign-in error copy.
    Error(String),
}

/// Map sanitized core failures to plain sign-in copy.
pub fn account_error(kind: CoreErrorKind) -> &'static str {
    match kind {
        CoreErrorKind::WrongCredentials => "Email or password is incorrect.",
        CoreErrorKind::Network => "Can't reach Stremio. Check your connection.",
        CoreErrorKind::Timeout => "Signing in took too long. Try again.",
        _ => "Something went wrong. Try again.",
    }
}

/// The same addons in any order, each as often. Whole descriptors are compared, as a changed
/// manifest can change what an addon offers.
fn same_addons(a: &[Descriptor], b: &[Descriptor]) -> bool {
    let count = |list: &[Descriptor], addon: &Descriptor| {
        list.iter().filter(|other| *other == addon).count()
    };
    a.len() == b.len() && a.iter().all(|addon| count(a, addon) == count(b, addon))
}

/// Whether what the last check heard still stands: results are kept by addon, so only who is
/// signed in and which addons they have matter, not their order.
fn keeps_health(was: &Account, now: &Account, before: &[Descriptor], after: &[Descriptor]) -> bool {
    was == now && same_addons(before, after)
}

impl AccountState {
    /// The addon link waiting to be previewed, left in place until there is an account to add it
    /// to: a link can open Panorama before the session has said who is signed in.
    pub fn take_addon_link(&mut self) -> Option<String> {
        match self.status {
            Account::SignedIn(_) => self.addon_link.take(),
            _ => None,
        }
    }
}

/// Who is signed in, and what their addons are and how those servers answer. Changes when the
/// session reports a profile or addon change, and when a background check hears back.
#[derive(Default)]
pub struct AccountState {
    pub status: Account,
    /// The session has said who is signed in, so a signed-out account is not just unread.
    pub known: bool,
    /// Installed addons in account order. Replaced only when they differ, so screens can tell a
    /// change by the pointer alone.
    pub installed: Arc<[Descriptor]>,
    /// An addon link opened from outside, for the Addons screen to preview once signed in.
    pub addon_link: Option<String>,
    /// Whether each addon's server answered, from the last background check.
    pub addon_health: std::collections::HashMap<panorama_core::addons::AddonKey, Health>,
    /// A stream addon failed the last check; the sidebar's Addons item says so.
    pub stream_trouble: bool,
    /// The background check of the addons' servers, while it runs.
    check: Option<Task<()>>,
    /// Follows the session's own changes.
    events: Option<Task<()>>,
    /// The sign-in or sign-out under way.
    auth: Option<Task<()>>,
}

/// What Home shows, and what its cards hand to the film page and back.
#[derive(Default)]
pub struct CatalogState {
    /// Visible catalog, retained during refresh or failed network work.
    pub page: Option<CatalogPage>,
    /// Catalog the user picked this session; `None` follows the saved or first one.
    pub remembered: Option<CatalogRef>,
    /// Sanitized catalog failure.
    pub error: Option<String>,
    /// Whether the initial catalog is being requested.
    pub loading: bool,
    /// Whether an appended page is being requested.
    pub loading_more: bool,
    /// Last selected card, shown while Film metadata arrives.
    pub film_preview: Option<FilmPreview>,
    /// The card a film page just shrank onto.
    pub quiet: Option<crate::zoom::Quiet>,
    /// Home switcher groups in account order.
    groups: Arc<[CatalogGroup]>,
    /// Newest `select_catalog` save, so superseded ones are skipped.
    saves: Arc<AtomicU64>,
    request: Option<Task<()>>,
}

/// Looking up and choosing sources, before and while a film plays.
#[derive(Default)]
pub struct SourceState {
    /// How the user wants sources picked, as Settings last saved it.
    pub prefs: crate::playback::source_prefs::SourcePrefs,
    /// An addon's order is being written; a change made meanwhile is written after it.
    pub(crate) saving_orders: bool,
    /// What the connection was last measured to carry. Measured often, so it notifies nobody.
    pub capacity: Option<crate::playback::health::Capacity>,
    /// Source lookups by film, reused between a click, the film page and a play.
    pub lookups: crate::source_lookup::SourceLookups,
    /// The film whose lookup feeds `streams`; a prefetch must not overwrite an open Player's.
    pub streams_for: Option<crate::source_lookup::LookupKey>,
    /// Stream groups for a film; Film keeps this current so an open Player follows late addons.
    pub streams: Option<(String, Arc<Vec<panorama_core::addons::StreamGroup>>)>,
    /// Films warmed ahead of a click.
    pub prefetch: crate::prefetch::Prefetch,
    /// Waits for the next episode's sources to open the best one ahead of its play.
    pub preload: Option<gpui::Task<()>>,
}

/// The play itself. The playback host owns what plays; its events go to the open player, and
/// only what other screens need is kept here.
#[derive(Default)]
pub struct PlaybackState {
    /// Source selected by Film for the next Player mount.
    pub selection: Option<crate::playback::selection::PlaybackSelection>,
    /// A play started from Home or Search, still looking up its sources for the open player.
    pub launch: Option<crate::playback::launch::Launch>,
    pub host: Option<crate::playback::host::PlaybackHost>,
    /// What the window's own chrome follows of the open player; notifies only when it changes.
    pub shell: Option<crate::playback::shell::ShellPlayerState>,
    /// Why this install can't play video, found once at launch.
    pub runtime_problem: Option<crate::playback::runtime::RuntimeProblem>,
    /// What the built-in player last decoded with, for Settings. Notifies nobody, as do the next.
    pub last_decoder: Option<String>,
    /// The renderer and dropped frames the built-in player last reported.
    pub last_renderer: Option<String>,
    pub last_dropped: panorama_mpv::DroppedFrames,
}

/// Settings' playback test and what captures of its reports show.
#[derive(Default)]
pub struct DiagnosticsState {
    /// The player behind Settings' Test playback, only while it runs.
    pub test_host: Option<crate::playback_test::Host>,
    /// How the last Test playback went.
    pub test_result: Option<crate::playback_test::Outcome>,
    /// Settings opens with its playback report shown, for a capture.
    pub report_preview: bool,
    /// A capture of Settings' Error reporting, and whether its sample is open.
    pub error_reporting_preview: Option<bool>,
}

/// The watch party, and what waits to be done for one.
pub struct PartyState {
    /// The watch party this window is in.
    pub live: Option<crate::party::Party>,
    /// How everyone's source keeps up in the party this person hosts. An entity of its own, as
    /// it changes about once a second and only the list of people shows it.
    pub health: gpui::Entity<crate::party::PartyHealth>,
    /// A film to open by id once the account is ready.
    pub pending_play: Option<crate::party::PendingPlay>,
    /// A film whose page should host a watch party once it has a source: Home's Watch together.
    pub host_on_open: Option<String>,
    /// The player open now shows what a friend's party has moved on from.
    pub(crate) left_behind: bool,
}

/// What app entities share, by domain. `cx.notify()` on this entity reaches every screen, so
/// whatever changes many times a second is an entity of its own ([`Self::images`],
/// [`PartyState::health`]) or is written without notifying.
pub struct AppState {
    pub account: AccountState,
    pub catalog: CatalogState,
    pub sources: SourceState,
    pub playback: PlaybackState,
    pub party: PartyState,
    pub diagnostics: DiagnosticsState,
    /// Newer versions of Panorama, and how far installing one has got.
    pub updates: crate::updater::Updates,
    /// The single renderer cache shared across retained Home entries.
    pub images: gpui::Entity<crate::image_cache::ImageCache>,
    pub continue_watching: gpui::Entity<crate::continue_watching::ContinueWatching>,
    /// Live services, absent after a startup failure.
    pub services: Option<Arc<Services>>,
    /// Startup failure shown with Reload Panorama.
    pub runtime_error: Option<String>,
    /// Panorama is shutting down.
    pub closing: bool,
    /// Counts TMDB keys saved or removed, so what was asked with the old one is asked again.
    pub tmdb_revision: u64,
    host: Arc<ServicesHost>,
    reload: Option<Task<()>>,
    device: Option<Task<()>>,
}

/// The card a film page opens from, standing in until its details load.
pub struct FilmPreview {
    pub film: panorama_core::addons::FilmDetails,
    /// The card's artwork was on screen, so the page keeps it rather than change the picture.
    pub shown: bool,
}

impl AppState {
    /// The account or its addons changed, so an earlier check no longer describes them. It
    /// is run again only if one already ran: servers are otherwise asked only from the Addons
    /// screen, since the stream addon is shared by everyone on the account and nothing should
    /// ping it in passing.
    fn refresh_health(&mut self, cx: &mut Context<Self>) {
        let checked = self.account.check.is_some() || !self.account.addon_health.is_empty();
        self.account.check = None;
        self.account.addon_health.clear();
        self.account.stream_trouble = false;
        if checked {
            self.check_addons(std::time::Duration::ZERO, cx);
        }
    }

    pub(crate) fn checking_addons(&self) -> bool {
        self.account.check.is_some()
    }

    /// Ask each installed addon's server whether it answers, after `delay`. A newer check
    /// replaces one still running. Fixture runs have no addons to ask.
    pub fn check_addons(&mut self, delay: std::time::Duration, cx: &mut Context<Self>) {
        let Some(services) = self.services.clone() else {
            return;
        };
        let Some(client) = services.addons.clone() else {
            return;
        };
        if !matches!(self.account.status, Account::SignedIn(_)) {
            self.account.check = None;
            self.account.addon_health.clear();
            self.account.stream_trouble = false;
            return;
        }
        let addons = self.account.installed.clone();
        self.account.check = Some(cx.spawn(async move |state, cx| {
            cx.background_executor().timer(delay).await;
            let streaming = addons
                .iter()
                .filter(|addon| panorama_core::addons::offers_streams(std::slice::from_ref(addon)))
                .filter_map(|addon| client.addon_key(addon).ok())
                .collect::<Vec<_>>();
            let (answers, mut answered) = futures::channel::mpsc::unbounded();
            let checks = client.health(&addons);
            let _job = Job(services.runtime.spawn(async move {
                let _ = checks.map(Ok).forward(answers).await;
            }));
            while let Some((key, health)) = answered.next().await {
                let current = state.update(cx, |state, cx| {
                    // The addons changed while this ran; their own check is on its way.
                    // A reorder alone starts no new check, so these answers still count.
                    if !same_addons(&state.account.installed, &addons) {
                        return false;
                    }
                    state.account.addon_health.insert(key, health);
                    state.account.stream_trouble = streaming.iter().any(|key| {
                        state
                            .account
                            .addon_health
                            .get(key)
                            .is_some_and(|health| *health != Health::Reachable)
                    });
                    cx.notify();
                    true
                });
                if !current.unwrap_or(false) {
                    break;
                }
            }
            let _ = state.update(cx, |state, cx| {
                state.account.check = None;
                cx.notify();
            });
        }));
    }

    /// Start GPUI consumers; all producers run on Tokio.
    pub fn new(
        host: Arc<ServicesHost>,
        initial: Result<Arc<Services>, StartupError>,
        cx: &mut Context<Self>,
    ) -> Self {
        let (services, runtime_error) = match initial {
            Ok(services) => (Some(services), None),
            Err(StartupError::Locked) => (None, Some("Panorama is already open.".into())),
            Err(StartupError::Failed(message)) => (None, Some(message)),
        };
        let fixtures = services
            .as_ref()
            .is_some_and(|services| services.addons.is_none());
        let images = cx.new(|cx| crate::image_cache::ImageCache::new(fixtures, cx));
        let continue_watching =
            cx.new(|cx| crate::continue_watching::ContinueWatching::new(services.clone(), cx));
        let prefs = services
            .as_ref()
            .map(|services| services.settings().sources)
            .unwrap_or_default();
        let mut state = Self {
            account: Default::default(),
            catalog: Default::default(),
            sources: SourceState {
                prefs,
                ..Default::default()
            },
            playback: Default::default(),
            party: PartyState {
                live: None,
                health: cx.new(|_| Default::default()),
                pending_play: None,
                host_on_open: None,
                left_behind: false,
            },
            diagnostics: Default::default(),
            updates: Default::default(),
            images,
            continue_watching,
            services,
            runtime_error,
            closing: false,
            tmdb_revision: 0,
            host,
            reload: None,
            device: None,
        };
        state.subscribe(cx);
        state.load(false, cx);
        state.check_runtime(cx);
        state.watch_device(cx);
        state
    }

    /// Reads what this computer is once, then its memory and screens while Panorama runs, and
    /// keeps the artwork cache within what they allow.
    fn watch_device(&mut self, cx: &mut Context<Self>) {
        let Some(services) = self.services.clone() else {
            return;
        };
        self.device = Some(cx.spawn(async move |state, cx| {
            let detect = services
                .runtime
                .spawn_blocking(|| {
                    (
                        crate::performance::detect(),
                        crate::performance::system_version(),
                    )
                })
                .await;
            if let Ok((device, system)) = detect {
                services.performance.detected(device, system);
                services.keep_fallback();
            }
            let mut before = None;
            loop {
                let sample = services
                    .runtime
                    .spawn_blocking(crate::performance::sample)
                    .await
                    .unwrap_or_default();
                let updated = state.update(cx, |state, cx| {
                    #[cfg(target_os = "macos")]
                    let sample = crate::performance::Sample {
                        hdr: panorama_mpv::displays_hdr(),
                        ..sample
                    };
                    let hdr = sample.hdr;
                    services.performance.sampled(sample);
                    let decision = services.performance.decision();
                    state.images.update(cx, |images, cx| {
                        let budget = if images.away() {
                            decision.artwork_away()
                        } else {
                            decision.artwork()
                        };
                        images.set_budget(budget, cx);
                        images.release_textures(cx);
                    });
                    // A player that is on follows HDR being turned on or off.
                    if before.replace((decision, hdr)) != Some((decision, hdr)) {
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    break;
                }
                cx.background_executor()
                    .timer(crate::performance::SAMPLE_EVERY)
                    .await;
            }
        }));
    }

    /// What automatic picks go by for a video that plays `seconds`.
    pub fn taste(&self, seconds: Option<f64>) -> crate::performance::Taste {
        crate::performance::Taste {
            seconds,
            budget: (self.sources.capacity)
                .and_then(|capacity| capacity.budget(std::time::Instant::now())),
            ..(self.services.as_ref())
                .map(|services| services.taste())
                .unwrap_or_default()
        }
    }

    /// Loads libmpv on a blocking worker so Home can say why playback won't work before anyone
    /// presses Play. Fixture runs keep whatever a capture forced.
    fn check_runtime(&mut self, cx: &mut Context<Self>) {
        if !self
            .services
            .as_ref()
            .is_some_and(|services| services.store.is_some())
        {
            return;
        }
        let check = self
            .host
            .runtime
            .spawn_blocking(|| crate::playback::runtime::load().err());
        cx.spawn(async move |state, cx| {
            if let Ok(problem) = check.await {
                let _ = state.update(cx, |state, cx| {
                    state.playback.runtime_problem = problem;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn subscribe(&mut self, cx: &mut Context<Self>) {
        let Some(services) = &self.services else {
            return;
        };
        let Some(session) = services.session.clone() else {
            self.account.status = Account::SignedIn("preview@panorama.local".into());
            return;
        };
        let (sender, mut receiver) = mpsc::unbounded();
        let job = Job(services.runtime.clone().spawn(async move {
            let mut events = session.lock().await.subscribe();
            loop {
                let (account, addons) = {
                    let session = session.lock().await;
                    let profile = session.profile();
                    let account = profile
                        .as_core()
                        .auth
                        .as_ref()
                        .map_or(Account::SignedOut, |auth| {
                            Account::SignedIn(auth.user.email.clone())
                        });
                    (account, session.installed_addons())
                };
                if sender.unbounded_send((account, addons)).is_err() {
                    break;
                }
                loop {
                    match events.recv().await {
                        Ok(CoreChange::ProfileChanged | CoreChange::AddonsChanged)
                        | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => break,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                        _ => {}
                    }
                }
            }
        }));
        self.account.events = Some(cx.spawn(async move |entity, cx| {
            let _job = job;
            while let Some((account, addons)) = receiver.next().await {
                if entity
                    .update(cx, |state, cx| {
                        let new_addons = *state.account.installed != *addons;
                        let changed = new_addons || state.account.status != account;
                        // Read before the new status and list are assigned.
                        let keep_health = keeps_health(
                            &state.account.status,
                            &account,
                            &state.account.installed,
                            &addons,
                        );
                        if !matches!(
                            state.account.status,
                            Account::Authenticating | Account::Error(_)
                        ) {
                            state.account.status = account;
                        }
                        if new_addons {
                            state.account.installed = addons.into();
                        }
                        state.tell_party_addons();
                        state.account.known = true;
                        if changed {
                            state.forget_sources(cx);
                        }
                        if changed
                            && !matches!(
                                state.account.status,
                                Account::Authenticating | Account::Error(_)
                            )
                        {
                            state.load(false, cx);
                            if !keep_health {
                                state.refresh_health(cx);
                            }
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    /// Refresh or append a page, retaining the visible cached cards.
    pub fn load(&mut self, more: bool, cx: &mut Context<Self>) {
        // An append waits out a refresh, which would replace the catalog it extends.
        if more
            && (self.catalog.loading
                || self.catalog.loading_more
                || self.catalog.page.as_ref().is_none_or(|p| !p.has_more))
        {
            return;
        }
        if !more {
            self.refresh_groups();
        }
        let Some(services) = &self.services else {
            return;
        };
        let next = if more {
            self.catalog
                .page
                .as_ref()
                .and_then(|page| page.source.clone().map(|source| (source, page.skip)))
        } else {
            None
        };
        let (job, mut receiver) = services.catalog(
            self.account.installed.clone(),
            self.catalog.remembered.clone(),
            next,
            more,
        );
        self.catalog.loading = !more;
        self.catalog.loading_more = more;
        self.catalog.error = None;
        self.catalog.request = Some(cx.spawn(async move |entity, cx| {
            let _job = job;
            while let Some(event) = receiver.next().await {
                if entity
                    .update(cx, |state, cx| {
                        match event {
                            ResourceEvent::CacheHit(page) | ResourceEvent::Fresh(page) => {
                                if more {
                                    if let Some(current) = &mut state.catalog.page {
                                        let mut films = current.films.to_vec();
                                        for film in page.films.iter() {
                                            if !films.iter().any(|f| f.id == film.id) {
                                                films.push(film.clone());
                                            }
                                        }
                                        current.films = films.into();
                                        current.skip = page.skip;
                                        current.has_more = page.has_more;
                                    }
                                } else {
                                    state.catalog.page = Some(page);
                                }
                                state.catalog.loading = false;
                                state.catalog.loading_more = false;
                            }
                            ResourceEvent::Failed(kind) => {
                                state.catalog.error = Some(
                                    match kind {
                                        FailureKind::Offline => {
                                            "Can't reach your film catalog. Check your connection."
                                        }
                                        FailureKind::Timeout => {
                                            "Loading films took too long. Try again."
                                        }
                                        _ => "Could not load popular films. Try again.",
                                    }
                                    .into(),
                                );
                                state.catalog.loading = false;
                                state.catalog.loading_more = false;
                            }
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
        cx.notify();
    }

    fn refresh_groups(&mut self) {
        self.catalog.groups = match self.services.as_ref().map(|s| s.addons.as_ref()) {
            None => Arc::default(),
            Some(Some(client)) => {
                let names: Vec<_> = self
                    .account
                    .installed
                    .iter()
                    .filter_map(|addon| {
                        let key = client.addon_key(addon).ok()?;
                        Some((key, display_text(&addon.summary().name, NAME_CAP)))
                    })
                    .collect();
                let catalogs = client.catalogs(&self.account.installed);
                [
                    (Kind::Movie, ""),
                    (Kind::Series, "Shows · "),
                    (Kind::Anime, "Anime · "),
                    (Kind::Library, "Library · "),
                    (Kind::Other, "Other · "),
                ]
                .into_iter()
                .flat_map(|(kind, prefix)| {
                    let (of_kind, _): (Vec<_>, Vec<_>) =
                        catalogs.iter().cloned().partition(|c| c.kind == kind);
                    let mut groups = catalog_groups(&names, &of_kind);
                    for group in &mut groups {
                        group.addon = format!("{prefix}{}", group.addon);
                    }
                    groups
                })
                .collect()
            }
            Some(None) => crate::addons_screen::fixture::groups().into(),
        };
        let flat = flatten(&self.catalog.groups);
        self.catalog.remembered = reconcile(self.catalog.remembered.take(), &flat);
    }

    /// Catalog groups for the Home switcher; empty unless signed in.
    pub fn switcher_groups(&self) -> Arc<[CatalogGroup]> {
        if matches!(self.account.status, Account::SignedIn(_)) {
            self.catalog.groups.clone()
        } else {
            Arc::default()
        }
    }

    /// Show another catalog on Home and remember it for the next launch.
    pub fn select_catalog(&mut self, catalog: CatalogRef, cx: &mut Context<Self>) {
        if let Some(services) = &self.services
            && let Some(session) = services.session.clone()
        {
            // Saves queue on the session lock in call order; one that a newer pick
            // overtook is skipped, so the last pick is what stays saved.
            let saved = catalog.clone();
            let id = self.catalog.saves.fetch_add(1, Ordering::SeqCst) + 1;
            let latest = Arc::clone(&self.catalog.saves);
            services.runtime.spawn(async move {
                let mut session = session.lock().await;
                if latest.load(Ordering::SeqCst) != id {
                    return;
                }
                if let Err(error) = session.set_home_catalog(Some(saved)).await {
                    crate::debug::log(format!("home catalog not saved: {error:?}"));
                }
            });
        }
        self.catalog.remembered = Some(catalog);
        self.catalog.page = None;
        self.load(false, cx);
    }

    /// Authenticate without retaining or logging credentials in the app state.
    pub fn sign_in(&mut self, email: String, password: String, cx: &mut Context<Self>) {
        if matches!(self.account.status, Account::Authenticating) {
            return;
        }
        let Some(services) = self.services.clone() else {
            return;
        };
        self.account.status = Account::Authenticating;
        let (sender, mut receiver) = mpsc::unbounded();
        let job = Job(services.runtime.clone().spawn(async move {
            let result = if let Some(session) = &services.session {
                let mut session = session.lock().await;
                session
                    .sign_in(email, password)
                    .await
                    .map(|profile| {
                        (
                            profile
                                .as_core()
                                .auth
                                .as_ref()
                                .map(|auth| auth.user.email.clone())
                                .unwrap_or_default(),
                            session.installed_addons(),
                        )
                    })
                    .map_err(|error| error.kind)
            } else {
                drop(password);
                Ok((email, vec![]))
            };
            let _ = sender.unbounded_send(result);
        }));
        self.account.auth = Some(cx.spawn(async move |entity, cx| {
            let _job = job;
            if let Some(result) = receiver.next().await {
                let _ = entity.update(cx, |state, cx| {
                    match result {
                        Ok((email, addons)) => {
                            state.account.status = Account::SignedIn(email);
                            if *state.account.installed != *addons {
                                state.account.installed = addons.into();
                            }
                            state.tell_party_addons();
                            state.forget_sources(cx);
                            state.load(false, cx);
                            state.refresh_health(cx);
                        }
                        Err(kind) => {
                            state.account.status = Account::Error(account_error(kind).into())
                        }
                    }
                    cx.notify();
                });
            }
        }));
        cx.notify();
    }

    /// Cancel a pending sign-in when its dialog closes.
    pub fn cancel_sign_in(&mut self, cx: &mut Context<Self>) {
        if matches!(
            self.account.status,
            Account::Authenticating | Account::Error(_)
        ) {
            self.account.auth = None;
            self.account.status = Account::SignedOut;
            cx.notify();
        }
    }

    /// Drop catalog requests before signing out, then fetch signed-out catalogs.
    pub fn sign_out(&mut self, cx: &mut Context<Self>) {
        self.catalog.request = None;
        self.catalog.page = None;
        self.catalog.remembered = None;
        self.account.installed = Arc::default();
        self.account.status = Account::SignedOut;
        self.forget_sources(cx);
        let Some(services) = self.services.clone() else {
            return;
        };
        let (sender, mut receiver) = mpsc::unbounded();
        let job = Job(services.runtime.clone().spawn(async move {
            let result = if let Some(session) = &services.session {
                session.lock().await.sign_out().await.map_err(|e| e.kind)
            } else {
                Ok(())
            };
            let _ = sender.unbounded_send(result);
        }));
        self.account.auth = Some(cx.spawn(async move |entity, cx| {
            let _job = job;
            if let Some(result) = receiver.next().await {
                let _ = entity.update(cx, |state, cx| {
                    if result.is_err() {
                        state.runtime_error = Some(
                            "Could not finish signing out. Reload Panorama to try again.".into(),
                        );
                    }
                    state.load(false, cx);
                });
            }
        }));
        cx.notify();
    }

    /// Restart failed services on Tokio, preserving the installed Env on retry, or finish signing
    /// out.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        if self.reload.is_some() {
            return;
        }
        // Live services mean signing out failed. The session they hold can try that again, and
        // another couldn't start before every screen let this one go.
        if self.services.is_some() {
            self.runtime_error = None;
            if matches!(self.account.status, Account::SignedOut) {
                self.sign_out(cx);
            } else {
                self.load(false, cx);
            }
            cx.notify();
            return;
        }
        self.account.events = None;
        self.catalog.request = None;
        self.account.auth = None;
        self.services = None;
        let host = self.host.clone();
        let (sender, mut receiver) = mpsc::unbounded();
        let job = Job(self.host.runtime.spawn(async move {
            let _ = sender.unbounded_send(host.start().await);
        }));
        self.reload = Some(cx.spawn(async move |entity, cx| {
            let _job = job;
            if let Some(result) = receiver.next().await {
                let _ = entity.update(cx, |state, cx| {
                    state.reload = None;
                    match result {
                        Ok(services) => {
                            state.services = Some(services.clone());
                            state.runtime_error = None;
                            state.sources.prefs = services.settings().sources;
                            state
                                .continue_watching
                                .update(cx, |watching, cx| watching.restart(Some(services), cx));
                            state.subscribe(cx);
                            state.load(false, cx);
                            state.check_runtime(cx);
                            state.watch_device(cx);
                        }
                        Err(StartupError::Locked) => {
                            state.runtime_error = Some("Panorama is already open.".into())
                        }
                        Err(StartupError::Failed(message)) => state.runtime_error = Some(message),
                    }
                    cx.notify();
                });
            }
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addon(id: &str, version: &str) -> Descriptor {
        Descriptor::from_core(
            serde_json::from_value(serde_json::json!({
                "transportUrl": format!("https://{id}.example.test/manifest.json"),
                "manifest": {
                    "id": id, "name": id, "version": version, "types": ["movie"],
                    "resources": ["stream"],
                },
            }))
            .expect("fixture descriptor"),
        )
    }

    #[test]
    fn reordered_addons_are_the_same() {
        let (a, b, c) = (
            addon("a", "1.0.0"),
            addon("b", "1.0.0"),
            addon("c", "1.0.0"),
        );
        assert!(same_addons(&[], &[]));
        assert!(same_addons(
            &[a.clone(), b.clone(), c.clone()],
            &[c.clone(), a.clone(), b.clone()]
        ));
        assert!(same_addons(
            &[a.clone(), a.clone(), b.clone()],
            &[a.clone(), b, a]
        ));
    }

    #[test]
    fn other_addons_are_not_the_same() {
        let (a, b, c) = (
            addon("a", "1.0.0"),
            addon("b", "1.0.0"),
            addon("c", "1.0.0"),
        );
        let both = [a.clone(), b.clone()];
        for other in [
            vec![a.clone(), b.clone(), c.clone()],
            vec![a.clone()],
            vec![a.clone(), c],
            // The same id and address with a changed manifest.
            vec![a.clone(), addon("b", "1.0.1")],
            vec![a.clone(), a.clone()],
            vec![],
        ] {
            assert!(!same_addons(&both, &other));
            assert!(!same_addons(&other, &both));
        }
        // Every addon is in both lists, but not as often.
        assert!(!same_addons(
            &[a.clone(), a.clone(), b.clone()],
            &[a, b.clone(), b]
        ));
    }

    #[test]
    fn health_is_kept_only_for_the_same_account_and_addons() {
        let (a, b) = (addon("a", "1.0.0"), addon("b", "1.0.0"));
        let (one, two) = (
            Account::SignedIn("one@example.test".into()),
            Account::SignedIn("two@example.test".into()),
        );
        let list = [a.clone(), b.clone()];
        let reordered = [b, a.clone()];
        assert!(keeps_health(&one, &one, &list, &reordered));
        assert!(!keeps_health(&one, &two, &list, &reordered));
        assert!(!keeps_health(&Account::SignedOut, &one, &list, &list));
        assert!(!keeps_health(&one, &one, &list, &[a]));
    }

    #[test]
    fn an_opened_addon_link_waits_for_an_account() {
        let link = "stremio://addon.example.test/manifest.json";
        let mut account = AccountState {
            addon_link: Some(link.into()),
            ..Default::default()
        };
        for status in [
            Account::SignedOut,
            Account::Authenticating,
            Account::Error("Try again".into()),
        ] {
            account.status = status;
            assert_eq!(account.take_addon_link(), None);
        }
        account.status = Account::SignedIn("sam@example.test".into());
        assert_eq!(account.take_addon_link().as_deref(), Some(link));
        assert_eq!(account.take_addon_link(), None);
    }

    #[test]
    fn each_account_failure_says_what_to_do() {
        for (kind, copy) in [
            (
                CoreErrorKind::WrongCredentials,
                "Email or password is incorrect.",
            ),
            (
                CoreErrorKind::Network,
                "Can't reach Stremio. Check your connection.",
            ),
            (
                CoreErrorKind::Timeout,
                "Signing in took too long. Try again.",
            ),
            (CoreErrorKind::Storage, "Something went wrong. Try again."),
            (
                CoreErrorKind::AlreadyInstalled,
                "Something went wrong. Try again.",
            ),
            (
                CoreErrorKind::Environment,
                "Something went wrong. Try again.",
            ),
            (CoreErrorKind::Other, "Something went wrong. Try again."),
        ] {
            assert_eq!(account_error(kind), copy);
        }
    }
}
