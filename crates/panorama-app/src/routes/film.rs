use crate::{
    app::AppShell,
    app_state::{Account, AppState},
    args::Args,
    home_layout::ViewSettings,
    image_cache::{CachedImage, ImageCache},
    services::Job,
};
use gpui::{Context, Entity, FocusHandle, ScrollHandle, Subscription, Task, WeakEntity, Window};
use panorama_core::addons::{Episode, FilmDetails, Kind, StreamGroup};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Instant,
};

#[path = "film_actions.rs"]
mod actions;
#[path = "film_credits.rs"]
mod credits;
#[path = "film_data.rs"]
mod data;
#[path = "film_episodes.rs"]
mod episodes;
#[path = "film_images.rs"]
mod images;
#[path = "film_view.rs"]
mod view;

/// Retained Film metadata and independent source, library and renderer lifetimes.
pub struct Film {
    shell: WeakEntity<AppShell>,
    state: Entity<AppState>,
    args: Args,
    entry: u64,
    id: String,
    scroll: ScrollHandle,
    metadata: Option<FilmDetails>,
    /// TMDB's artwork, once settled for this visit: a later answer never changes the banner.
    art: Option<Option<Arc<panorama_core::tmdb::Artwork>>>,
    loading: bool,
    details_error: bool,
    /// The last details lookup failed, whatever the card already gave the page.
    details_failed: bool,
    groups: Arc<Vec<StreamGroup>>,
    selected: Option<crate::playback::selection::SourceRef>,
    resume: Option<panorama_core::stremio::ResumePoint>,
    /// The episode the account stands at, wherever in it.
    pointer: Option<panorama_core::stremio::EpisodePointer>,
    /// Where this computer last left each episode.
    resumes: crate::playback::habits::EpisodeResumes,
    meta_base: Option<url::Url>,
    sources_loading: bool,
    sources_error: bool,
    /// Opened by Home's Watch together: host as soon as a source is chosen.
    host_on_open: bool,
    /// The addons' subtitle files found so far.
    subtitles: Vec<panorama_core::addons::SubtitleSource>,
    /// The lookup of those still to come. Play does not wait for it.
    subtitle_lookup: Option<crate::playback::selection::SubtitleLookup>,
    saved: bool,
    saving: bool,
    watchlist_error: bool,
    /// Awards below the hero; empty until they arrive or when neither MUBI nor Wikidata has any.
    awards: Vec<panorama_core::credits::Award>,
    /// The Awards & Festivals carousel.
    awards_rail: crate::carousel::Carousel,
    /// One per tile shown, for the tiles that open a festival page.
    award_tiles: Vec<FocusHandle>,
    /// One per tile shown, for its "+N More".
    award_more: Vec<FocusHandle>,
    /// One per director, genre and person that opens a page, by the row it is in.
    links: HashMap<(&'static str, usize), FocusHandle>,
    /// Tiles opened past their first lines, by index.
    awards_expanded: std::collections::HashSet<usize>,
    /// The banner's trailer, handed on from the card that opened the page or its own.
    banner_trailer: crate::trailer_preview::BannerTrailer,
    trailer_pacer: crate::trailer_preview::TrailerPacer,
    /// The title's own type, carried by every addon request for it.
    kind: Kind,
    /// What Play plays: the film, or an episode once a show's are known.
    target: Option<String>,
    /// Why a show has nothing to play, when that is no fault: caught up, or not out yet.
    rest: Option<crate::film_display::Primary>,
    /// A show's episodes in watch order. `metadata` keeps none, since it is cloned to render.
    episodes: Arc<Vec<Episode>>,
    tabs: Vec<episodes::Tab>,
    /// TMDB's stills and synopses, laid over `episodes` whenever either arrives.
    tmdb_episodes: Option<Arc<Vec<panorama_core::tmdb::TmdbEpisode>>>,
    tmdb_task: Option<Task<()>>,
    /// The episodes listed when `tmdb_task` asked, so ones the addon adds later are asked for too.
    tmdb_listed: Vec<(u32, u32)>,
    /// The tab picked by hand; until then the strip follows `target`.
    tab: Option<usize>,
    tab_focus: Vec<FocusHandle>,
    season_slide: crate::tab_strip::Slide,
    episode_focus: Vec<FocusHandle>,
    episode_rail: crate::carousel::Carousel,
    /// The target the episodes last scrolled to; they go to each only once.
    arrived: Option<String>,
    watched: HashSet<String>,
    watched_task: Option<Task<()>>,
    /// The Cast & Crew carousel.
    people_rail: crate::carousel::Carousel,
    account: Account,
    installed: Arc<[panorama_core::stremio::Descriptor]>,
    back: FocusHandle,
    primary: FocusHandle,
    watchlist: FocusHandle,
    watch_together: FocusHandle,
    start_over: FocusHandle,
    retry_details: FocusHandle,
    launched: Instant,
    /// When everything was in, or the wait ran out; the page holds on its banner until then.
    revealed: Option<Instant>,
    reserve_ratings: bool,
    /// The foreign title lookup is still out.
    original_pending: bool,
    /// The title in the film's own language, when its metadata has none.
    original_title: Option<String>,
    /// TMDB's English title, set only when the user saved a TMDB key.
    english_title: Option<String>,
    /// A series' directors from TMDB, which its addons do not name.
    directors: Vec<String>,
    /// And its country, for a page whose addon gives none.
    country: Option<String>,
    /// The card this page was opened from.
    card: Option<FilmDetails>,
    /// The color of the card this page was opened from, if its artwork is still cached.
    tint: Option<gpui::Hsla>,
    debug_step: usize,
    images: Entity<ImageCache>,
    details_task: Option<Task<()>>,
    sources_seen: Option<Arc<Vec<panorama_core::addons::StreamGroup>>>,
    /// The link Play would open, and the wait until it is opened ahead.
    preload: Option<(panorama_core::media::fetch::MediaSource, Task<()>)>,
    /// `groups`, with what their labels say.
    reading: crate::playback::facts::Reading,
    /// What `selected` was picked by, the user's preferences with it.
    taste: crate::performance::Taste,
    /// How many of `groups`' sources Panorama can play, whatever the preferences hide.
    playable: usize,
    /// The Sources button.
    sources_button: FocusHandle,
    subtitles_task: Option<Task<()>>,
    library_task: Option<Task<()>>,
    save_task: Option<Task<()>>,
    credits_task: Option<Task<()>>,
    original_task: Option<Task<()>>,
    _state: Subscription,
    _shell: Subscription,
    _images: Subscription,
}
impl Film {
    /// The banner's trailer, for the zoom back onto the card the page grew from.
    pub fn take_trailer(&mut self) -> Option<crate::trailer_preview::TrailerPreview> {
        self.banner_trailer.take()
    }

    /// Start details and sources together, with the clicked card as a placeholder.
    pub fn new(
        id: String,
        kind: Kind,
        entry: u64,
        shell: WeakEntity<AppShell>,
        state: Entity<AppState>,
        args: Args,
        cx: &mut Context<Self>,
    ) -> Self {
        let current = state.read(cx);
        let preview = current
            .catalog
            .film_preview
            .as_ref()
            .filter(|preview| preview.film.id == id);
        // `card` holds the artwork already on screen, so nothing is left to look up.
        let art = preview.is_some_and(|preview| preview.shown).then_some(None);
        let metadata = preview.map(|preview| preview.film.clone()).or_else(|| {
            current
                .catalog
                .page
                .as_ref()?
                .films
                .iter()
                .find(|film| film.id == id)
                .cloned()
        });
        let card = metadata.clone();
        let host_on_open = current.party.host_on_open.as_ref() == Some(&id);
        let images = current.images.clone();
        let tint = metadata.as_ref().and_then(|film| {
            [&film.background, &film.poster]
                .into_iter()
                .flatten()
                .find_map(|url| images.read(cx).tint(url.as_str()))
        });
        let awards_expanded = if args.awards_expand_first {
            std::collections::HashSet::from([0])
        } else {
            Default::default()
        };
        let account = current.account.status.clone();
        let installed = current.account.installed.clone();
        let observer = cx.observe(&state, |film, state, cx| {
            let state = state.read(cx);
            let changed = film.account != state.account.status
                || !Arc::ptr_eq(&film.installed, &state.account.installed);
            if changed {
                film.account = state.account.status.clone();
                film.installed = state.account.installed.clone();
            }
            film.sync_sources(state);
            film.arm_preload(cx);
            if changed {
                film.load_sources(false, cx);
                film.subscribe_library(cx);
            }
            cx.notify();
        });
        let shell_observer = shell
            .upgrade()
            .map(|shell| {
                cx.observe(&shell, |film: &mut Self, _, cx| {
                    film.arm_preload(cx);
                    cx.notify();
                })
            })
            .unwrap_or_else(|| cx.on_release(|_, _| {}));
        let image_observer = cx.observe(&images, |_, _, cx| cx.notify());
        let target = (kind == Kind::Movie).then(|| id.clone());
        let mut film = Self {
            kind,
            target,
            rest: None,
            episodes: Arc::default(),
            tabs: vec![],
            tab: None,
            tab_focus: vec![],
            season_slide: Default::default(),
            episode_focus: vec![],
            episode_rail: Default::default(),
            arrived: None,
            watched: HashSet::new(),
            watched_task: None,
            shell,
            state,
            args,
            entry,
            id,
            scroll: ScrollHandle::new(),
            metadata,
            art,
            loading: true,
            details_error: false,
            details_failed: false,
            groups: Arc::default(),
            selected: None,
            resume: None,
            pointer: None,
            resumes: Default::default(),
            meta_base: None,
            sources_loading: true,
            host_on_open,
            subtitles: vec![],
            subtitle_lookup: None,
            sources_error: false,
            saved: false,
            saving: false,
            watchlist_error: false,
            awards: vec![],
            awards_rail: Default::default(),
            award_tiles: vec![],
            award_more: vec![],
            links: HashMap::new(),
            awards_expanded,
            banner_trailer: Default::default(),
            trailer_pacer: Default::default(),
            people_rail: Default::default(),
            account,
            installed,
            back: cx.focus_handle(),
            primary: cx.focus_handle(),
            watchlist: cx.focus_handle(),
            watch_together: cx.focus_handle(),
            start_over: cx.focus_handle(),
            taste: Default::default(),
            playable: 0,
            reading: Default::default(),
            sources_button: cx.focus_handle(),
            retry_details: cx.focus_handle(),
            launched: Instant::now(),
            revealed: None,
            reserve_ratings: false,
            original_pending: false,
            original_title: None,
            english_title: None,
            directors: Vec::new(),
            country: None,
            card,
            tint,
            debug_step: 0,
            images,
            details_task: None,
            sources_seen: None,
            preload: None,
            subtitles_task: None,
            library_task: None,
            save_task: None,
            credits_task: None,
            original_task: None,
            tmdb_episodes: None,
            tmdb_task: None,
            tmdb_listed: vec![],
            _state: observer,
            _shell: shell_observer,
            _images: image_observer,
        };
        if host_on_open {
            film.state
                .update(cx, |state, _| state.party.host_on_open = None);
        }
        film.load_details(false, cx);
        film.load_sources(false, cx);
        film.load_credits(cx);
        film.subscribe_library(cx);
        film
    }
    fn settings(&self, window: &Window, cx: &Context<Self>) -> ViewSettings {
        let (theme, active, keyboard, reduced) = self
            .shell
            .upgrade()
            .map(|shell| {
                let shell = shell.read(cx);
                (
                    shell.theme,
                    shell.is_current(self.entry),
                    shell.keyboard_navigation,
                    shell.reduced_motion,
                )
            })
            .unwrap_or_default();
        ViewSettings {
            width: f32::from(window.viewport_size().width),
            // The titlebar overlays the page on every platform.
            height: f32::from(window.viewport_size().height),
            theme,
            active,
            keyboard,
            reduced,
        }
    }
}
