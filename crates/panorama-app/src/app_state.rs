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
#[derive(Clone, PartialEq, Eq)]
pub enum Account {
    /// No authenticated account.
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

/// Account, installed addons and cache-first Home data shared by app entities.
pub struct AppState {
    /// Current account state.
    pub account: Account,
    /// Installed addons in account order. Replaced only when they differ, so screens can tell a
    /// change by the pointer alone.
    pub installed: Arc<[Descriptor]>,
    /// The session has said who is signed in, so a signed-out account is not just unread.
    pub account_known: bool,
    /// An addon link opened from outside, for the Addons screen to preview when it opens.
    pub addon_link: Option<String>,
    /// Live services, absent after a startup failure.
    pub services: Option<Arc<Services>>,
    /// Startup failure shown with Reload Panorama.
    pub runtime_error: Option<String>,
    /// Why this install can't play video, found once at launch.
    pub runtime_problem: Option<crate::playback::runtime::RuntimeProblem>,
    /// Visible catalog, retained during refresh or failed network work.
    pub catalog: Option<CatalogPage>,
    /// Catalog the user picked this session; `None` follows the saved or first one.
    pub remembered: Option<CatalogRef>,
    /// Home switcher groups in account order.
    catalog_groups: Arc<[CatalogGroup]>,
    /// Newest `select_catalog` save, so superseded ones are skipped.
    saves: Arc<AtomicU64>,
    /// Sanitized catalog failure.
    pub catalog_error: Option<String>,
    /// Whether the initial catalog is being requested.
    pub loading: bool,
    /// Whether an appended page is being requested.
    pub loading_more: bool,
    /// The single renderer cache shared across retained Home entries.
    pub images: gpui::Entity<crate::image_cache::ImageCache>,
    pub continue_watching: gpui::Entity<crate::continue_watching::ContinueWatching>,
    /// How everyone's source keeps up in the party this person hosts.
    pub party_health: gpui::Entity<crate::party::PartyHealth>,
    /// Last selected card, shown while Film metadata arrives.
    pub film_preview: Option<FilmPreview>,
    /// A film whose page should host a watch party once it has a source: Home's Watch together.
    pub host_on_open: Option<String>,
    /// Whether each addon's server answered, from the last background check.
    pub addon_health:
        std::collections::HashMap<panorama_core::addons::AddonKey, panorama_core::addons::Health>,
    /// A stream addon failed the last check; the sidebar's Addons item says so.
    pub stream_trouble: bool,
    health: Option<Task<()>>,
    /// How the user wants sources picked, as Settings last saved it.
    pub source_prefs: crate::playback::source_prefs::SourcePrefs,
    /// An addon's order is being written; a change made meanwhile is written after it.
    pub(crate) saving_orders: bool,
    /// The card a film page just shrank onto.
    pub quiet: Option<crate::zoom::Quiet>,
    pub capacity: Option<crate::playback::health::Capacity>,
    /// Source lookups by film, reused between a click, the film page and a play.
    pub source_lookups: crate::source_lookup::SourceLookups,
    /// The film whose lookup feeds `streams`; a prefetch must not overwrite an open Player's.
    pub streams_for: Option<crate::source_lookup::LookupKey>,
    /// Films warmed ahead of a click.
    pub prefetch: crate::prefetch::Prefetch,
    /// Stream groups for a film; Film keeps this current so an open Player follows late addons.
    pub streams: Option<(String, Arc<Vec<panorama_core::addons::StreamGroup>>)>,
    /// Source selected by Film for the next Player mount.
    pub playback: Option<crate::playback::selection::PlaybackSelection>,
    /// A play started from Home or Search, still looking up its sources for the open player.
    pub launch: Option<crate::playback::launch::Launch>,
    pub closing: bool,
    pub player: Option<crate::playback::shell::ShellPlayerState>,
    pub last_decoder: Option<String>,
    /// The renderer and dropped frames the built-in player last reported.
    pub last_renderer: Option<String>,
    pub last_dropped: panorama_mpv::DroppedFrames,
    pub playback_host: Option<crate::playback::host::PlaybackHost>,
    /// The player behind Settings' Test playback, only while it runs.
    pub test_host: Option<crate::playback_test::Host>,
    /// Settings opens with its playback report shown, for a capture.
    pub report_preview: bool,
    /// A capture of Settings' Error reporting, and whether its sample is open.
    pub error_reporting_preview: Option<bool>,
    /// How the last Test playback went.
    pub test_result: Option<crate::playback_test::Outcome>,
    /// The watch party this window is in.
    pub party: Option<crate::party::Party>,
    /// A film to open by id once the account is ready.
    pub pending_play: Option<crate::party::PendingPlay>,
    /// The player open now shows what a friend's party has moved on from.
    pub(crate) party_left_behind: bool,
    /// Newer versions of Panorama, and how far installing one has got.
    pub updates: crate::updater::Updates,
    host: Arc<ServicesHost>,
    events: Option<Task<()>>,
    request: Option<Task<()>>,
    auth: Option<Task<()>>,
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
        let checked = self.health.is_some() || !self.addon_health.is_empty();
        self.health = None;
        self.addon_health.clear();
        self.stream_trouble = false;
        if checked {
            self.check_addons(std::time::Duration::ZERO, cx);
        }
    }

    pub(crate) fn checking_addons(&self) -> bool {
        self.health.is_some()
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
        if !matches!(self.account, Account::SignedIn(_)) {
            self.health = None;
            self.addon_health.clear();
            self.stream_trouble = false;
            return;
        }
        let addons = self.installed.clone();
        self.health = Some(cx.spawn(async move |state, cx| {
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
                    if !Arc::ptr_eq(&state.installed, &addons) {
                        return false;
                    }
                    state.addon_health.insert(key, health);
                    state.stream_trouble = streaming.iter().any(|key| {
                        state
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
                state.health = None;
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
        let mut state = Self {
            images,
            continue_watching,
            party_health: cx.new(|_| Default::default()),
            film_preview: None,
            host_on_open: None,
            addon_health: Default::default(),
            stream_trouble: false,
            health: None,
            saving_orders: false,
            source_prefs: services
                .as_ref()
                .map(|services| services.settings().sources)
                .unwrap_or_default(),
            quiet: None,
            capacity: None,
            source_lookups: Default::default(),
            streams_for: None,
            prefetch: Default::default(),
            streams: None,
            playback: None,
            launch: None,
            last_decoder: None,
            last_renderer: None,
            last_dropped: Default::default(),
            playback_host: None,
            test_host: None,
            test_result: None,
            report_preview: false,
            error_reporting_preview: None,
            party: None,
            pending_play: None,
            party_left_behind: false,
            updates: Default::default(),
            player: None,
            closing: false,
            account: Account::SignedOut,
            installed: Arc::default(),
            account_known: false,
            addon_link: None,
            services,
            runtime_error,
            runtime_problem: None,
            catalog: None,
            remembered: None,
            catalog_groups: Arc::default(),
            saves: Arc::new(AtomicU64::new(0)),
            catalog_error: None,
            loading: false,
            loading_more: false,
            host,
            events: None,
            request: None,
            auth: None,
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
            budget: (self.capacity).and_then(|capacity| capacity.budget(std::time::Instant::now())),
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
                    state.runtime_problem = problem;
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
            self.account = Account::SignedIn("preview@panorama.local".into());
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
        self.events = Some(cx.spawn(async move |entity, cx| {
            let _job = job;
            while let Some((account, addons)) = receiver.next().await {
                if entity
                    .update(cx, |state, cx| {
                        let new_addons = *state.installed != *addons;
                        let changed = new_addons || state.account != account;
                        if !matches!(state.account, Account::Authenticating | Account::Error(_)) {
                            state.account = account;
                        }
                        if new_addons {
                            state.installed = addons.into();
                        }
                        state.tell_party_addons();
                        state.account_known = true;
                        if changed {
                            state.forget_sources(cx);
                        }
                        if changed
                            && !matches!(state.account, Account::Authenticating | Account::Error(_))
                        {
                            state.load(false, cx);
                            state.refresh_health(cx);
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
            && (self.loading
                || self.loading_more
                || self.catalog.as_ref().is_none_or(|p| !p.has_more))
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
                .as_ref()
                .and_then(|page| page.source.clone().map(|source| (source, page.skip)))
        } else {
            None
        };
        let (job, mut receiver) =
            services.catalog(self.installed.clone(), self.remembered.clone(), next, more);
        self.loading = !more;
        self.loading_more = more;
        self.catalog_error = None;
        self.request = Some(cx.spawn(async move |entity, cx| {
            let _job = job;
            while let Some(event) = receiver.next().await {
                if entity
                    .update(cx, |state, cx| {
                        match event {
                            ResourceEvent::CacheHit(page) | ResourceEvent::Fresh(page) => {
                                if more {
                                    if let Some(current) = &mut state.catalog {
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
                                    state.catalog = Some(page);
                                }
                                state.loading = false;
                                state.loading_more = false;
                            }
                            ResourceEvent::Failed(kind) => {
                                state.catalog_error = Some(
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
                                state.loading = false;
                                state.loading_more = false;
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
        self.catalog_groups = match self.services.as_ref().map(|s| s.addons.as_ref()) {
            None => Arc::default(),
            Some(Some(client)) => {
                let names: Vec<_> = self
                    .installed
                    .iter()
                    .filter_map(|addon| {
                        let key = client.addon_key(addon).ok()?;
                        Some((key, display_text(&addon.summary().name, NAME_CAP)))
                    })
                    .collect();
                let catalogs = client.catalogs(&self.installed);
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
        let flat = flatten(&self.catalog_groups);
        self.remembered = reconcile(self.remembered.take(), &flat);
    }

    /// Catalog groups for the Home switcher; empty unless signed in.
    pub fn switcher_groups(&self) -> Arc<[CatalogGroup]> {
        if matches!(self.account, Account::SignedIn(_)) {
            self.catalog_groups.clone()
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
            let id = self.saves.fetch_add(1, Ordering::SeqCst) + 1;
            let latest = Arc::clone(&self.saves);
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
        self.remembered = Some(catalog);
        self.catalog = None;
        self.load(false, cx);
    }

    /// Authenticate without retaining or logging credentials in the app state.
    pub fn sign_in(&mut self, email: String, password: String, cx: &mut Context<Self>) {
        if matches!(self.account, Account::Authenticating) {
            return;
        }
        let Some(services) = self.services.clone() else {
            return;
        };
        self.account = Account::Authenticating;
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
        self.auth = Some(cx.spawn(async move |entity, cx| {
            let _job = job;
            if let Some(result) = receiver.next().await {
                let _ = entity.update(cx, |state, cx| {
                    match result {
                        Ok((email, addons)) => {
                            state.account = Account::SignedIn(email);
                            if *state.installed != *addons {
                                state.installed = addons.into();
                            }
                            state.tell_party_addons();
                            state.forget_sources(cx);
                            state.load(false, cx);
                            state.refresh_health(cx);
                        }
                        Err(kind) => state.account = Account::Error(account_error(kind).into()),
                    }
                    cx.notify();
                });
            }
        }));
        cx.notify();
    }

    /// Cancel a pending sign-in when its dialog closes.
    pub fn cancel_sign_in(&mut self, cx: &mut Context<Self>) {
        if matches!(self.account, Account::Authenticating | Account::Error(_)) {
            self.auth = None;
            self.account = Account::SignedOut;
            cx.notify();
        }
    }

    /// Drop catalog requests before signing out, then fetch signed-out catalogs.
    pub fn sign_out(&mut self, cx: &mut Context<Self>) {
        self.request = None;
        self.catalog = None;
        self.remembered = None;
        self.installed = Arc::default();
        self.account = Account::SignedOut;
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
        self.auth = Some(cx.spawn(async move |entity, cx| {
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

    /// Restart failed services on Tokio, preserving the installed Env on retry.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        if self.reload.is_some() {
            return;
        }
        self.events = None;
        self.request = None;
        self.auth = None;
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
                            state
                                .continue_watching
                                .update(cx, |watching, cx| watching.restart(Some(services), cx));
                            state.subscribe(cx);
                            state.load(false, cx);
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
    #[test]
    fn account_failures_never_expose_core_diagnostics() {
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
