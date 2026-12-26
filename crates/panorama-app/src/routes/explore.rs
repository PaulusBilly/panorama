//! Explore: every title the installed addons list, by genre, and by who directed it.
use crate::{
    app::AppShell,
    app_state::AppState,
    args::Args,
    catalog_switcher::CatalogSwitcher,
    film_grid::{FilmGrid, GridHost, reveal},
    filmography::{self, Director, DirectorSort, Filmography},
    grid_page::{self, Top},
    home_layout::{Grid, ViewSettings},
    image_cache::ImageCache,
    router::{ExploreTab, Route},
    services::Job,
    tab_strip::{self, Slide},
    theme::{Place, Typography, focus_ring, space},
    ui::{browse_title, empty_state::EmptyState, page_header_tabs},
    zoom::CardArt,
};
use browse::Filter;
use futures::{
    FutureExt, StreamExt,
    future::{Either, select},
};
use gpui::{
    Context, Div, Entity, FocusHandle, ScrollHandle, Stateful, Subscription, Task, WeakEntity,
    Window, div, point, prelude::*, px,
};
use panorama_core::{
    addons::{CatalogRef, FailureKind, FilmDetails, Genres, Kind, ResourceEvent, genre_key},
    stremio::Descriptor,
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

mod browse;
mod controls;
pub(crate) mod directors;

/// The row under the tabs: pills, or the director picked, with the control at its end.
const CONTROLS: f32 = crate::ui::pill::HEIGHT;
/// Film catalogs, and genres of the first one, asked for directors beyond the saved ones.
const DIRECTOR_CATALOGS: usize = 3;
const DIRECTOR_GENRES: [&str; 8] = [
    "Drama",
    "Comedy",
    "Thriller",
    "Crime",
    "Horror",
    "Romance",
    "Sci-Fi",
    "Animation",
];
/// The portraits show together once this many directors are known, or after `PATIENCE`.
const ENOUGH_DIRECTORS: usize = 30;
const PATIENCE: Duration = Duration::from_millis(2500);
/// How long the first catalog to answer waits for the others, so a page shows at once.
const TOGETHER: Duration = Duration::from_millis(700);
/// Batches in a row that add nothing, after which the catalogs are taken to be done: an addon
/// that repeats a page would otherwise be asked for ever.
const STALL_LIMIT: usize = 5;

/// One catalog behind the grid and how far into it the grid has read.
struct Source {
    catalog: CatalogRef,
    skip: usize,
    more: bool,
}

/// Counts a batch every catalog answered. An empty one may only have been filtered away, so the
/// catalogs stay open until several in a row add nothing.
fn settle(sources: &mut [Source], stalled: &mut usize, added: usize) {
    *stalled = if added == 0 { *stalled + 1 } else { 0 };
    if *stalled >= STALL_LIMIT {
        sources.iter_mut().for_each(|source| source.more = false);
    }
}

/// The films the directors come from, and the search for more of them.
#[derive(Default)]
struct Discovery {
    known: Vec<FilmDetails>,
    /// Which search is in force; an older one's answers are dropped.
    generation: u64,
    task: Option<Task<()>>,
    /// Ends the wait for [`ENOUGH_DIRECTORS`].
    patience: Option<Task<()>>,
    /// That wait is over.
    late: bool,
}

impl Discovery {
    /// Whether to search: nothing is known yet, or a retry was asked for.
    fn wanted(&self, retry: bool) -> bool {
        retry || self.known.is_empty()
    }

    /// Forgets the films and the search under way; returns the next one's generation.
    fn restart(&mut self) -> u64 {
        self.known.clear();
        (self.task, self.patience, self.late) = (None, None, false);
        self.generation += 1;
        self.generation
    }

    /// Takes what the search of `generation` found, unless a newer one replaced it.
    fn add(&mut self, generation: u64, films: Vec<FilmDetails>) -> bool {
        let current = generation == self.generation;
        if current {
            self.known.extend(films);
        }
        current
    }
}

pub struct Explore {
    shell: WeakEntity<AppShell>,
    state: Entity<AppState>,
    /// History entry.
    id: u64,
    tab: ExploreTab,
    filter: Filter,
    /// Set for a page opened on one director's films.
    director: Option<String>,
    genres: Genres,
    /// The catalogs of the choice picked, empty before one is; the first choice stands in when
    /// they can't answer the filter.
    catalog: Vec<CatalogRef>,
    sources: Vec<Source>,
    /// Batches in a row that added nothing.
    stalled: usize,
    loading: bool,
    /// The films were asked for since the addons last changed.
    listed: bool,
    error: Option<&'static str>,
    request: Option<Task<()>>,
    discovery: Discovery,
    directors: Vec<Director>,
    sort: DirectorSort,
    finding: bool,
    filmography: Option<Entity<Filmography>>,
    _filmography: Option<Subscription>,
    /// The addons the page was last loaded for.
    asked: Option<Arc<[Descriptor]>>,
    opening: Option<Task<()>>,
    grid: FilmGrid,
    /// A director's films, waiting to go in the grid.
    arrived: Option<Arc<[FilmDetails]>>,
    trailer_pacer: crate::trailer_preview::TrailerPacer,
    top: Top,
    scroll: ScrollHandle,
    images: Entity<ImageCache>,
    menu: CatalogSwitcher,
    menu_scroll: ScrollHandle,
    tabs: [FocusHandle; 2],
    tab_slide: Slide,
    pills: Vec<FocusHandle>,
    pill_slide: Slide,
    director_focus: Vec<FocusHandle>,
    clear: FocusHandle,
    profile: FocusHandle,
    retry: FocusHandle,
    _images: Subscription,
    _state: Subscription,
    _shell: Option<Subscription>,
}

impl Explore {
    pub fn new(
        shell: WeakEntity<AppShell>,
        state: Entity<AppState>,
        args: Args,
        id: u64,
        (tab, genre, director): (ExploreTab, Option<String>, Option<String>),
        cx: &mut Context<Self>,
    ) -> Self {
        let images = state.read(cx).images.clone();
        let image_observer = cx.observe(&images, |_, _, cx| cx.notify());
        let state_observer = cx.observe(&state, |explore, _, cx| {
            explore.sync(cx);
            cx.notify();
        });
        let shell_observer = shell.upgrade().map(|shell| {
            cx.observe(&shell, |explore: &mut Self, shell, cx| {
                let current = shell.read(cx).is_current(explore.id);
                filmography::cancel_if_left(&mut explore.opening, current);
                cx.notify();
            })
        });
        let series = genre
            .as_deref()
            .is_some_and(|genre| genre_key(genre) == genre_key(Route::SERIES));
        let filmography = director.clone().map(|name| {
            let state = state.clone();
            cx.new(|cx| Filmography::new(name, true, state, cx))
        });
        let film_observer = filmography.as_ref().map(|of| {
            cx.observe(of, |explore, of, cx| {
                let films = &of.read(cx).films;
                explore.arrived = (*explore.grid.films != **films).then(|| films.clone());
                cx.notify();
            })
        });
        let mut explore = Self {
            shell,
            state,
            id,
            tab,
            filter: Filter {
                genre: genre.filter(|_| !series),
                kind: series.then_some(Kind::Series),
            },
            director,
            genres: Genres::default(),
            catalog: vec![],
            sources: vec![],
            stalled: 0,
            loading: true,
            listed: false,
            error: None,
            request: None,
            discovery: Discovery::default(),
            directors: vec![],
            sort: DirectorSort::default(),
            finding: true,
            filmography,
            _filmography: film_observer,
            asked: None,
            opening: None,
            grid: FilmGrid::new(args.hover_first_card, cx),
            arrived: None,
            trailer_pacer: Default::default(),
            top: Top::default(),
            scroll: ScrollHandle::new(),
            images,
            menu: CatalogSwitcher::new(cx.focus_handle(), cx.focus_handle()),
            menu_scroll: ScrollHandle::new(),
            tabs: [cx.focus_handle(), cx.focus_handle()],
            tab_slide: Slide::default(),
            pills: vec![],
            pill_slide: Slide::default(),
            director_focus: vec![],
            clear: cx.focus_handle(),
            profile: cx.focus_handle(),
            retry: cx.focus_handle(),
            _images: image_observer,
            _state: state_observer,
            _shell: shell_observer,
        };
        explore.sync(cx);
        explore
    }

    /// Load once the services are up, and again when the installed addons change.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let Some(services) = state.services.clone() else {
            return;
        };
        let addons = state.account.installed.clone();
        if self
            .asked
            .as_ref()
            .is_some_and(|asked| Arc::ptr_eq(asked, &addons))
        {
            return;
        }
        self.genres = services.genres(&addons);
        self.asked = Some(addons);
        self.discovery.restart();
        self.directors.clear();
        self.finding = true;
        self.listed = false;
        self.load_tab(cx);
    }

    fn load_tab(&mut self, cx: &mut Context<Self>) {
        match (self.tab, &self.director) {
            (ExploreTab::FilmsAndSeries, _) if self.listed => {}
            (ExploreTab::FilmsAndSeries, _) => self.load(cx),
            (ExploreTab::Directors, None) => self.find_directors(false, cx),
            (ExploreTab::Directors, Some(_)) => {}
        }
    }

    fn in_force(&self, choices: &[browse::Choice]) -> Option<usize> {
        browse::in_force(&self.genres, choices, &self.catalog, &self.filter)
    }

    /// The catalogs the grid lists.
    fn catalogs(&self) -> Vec<CatalogRef> {
        let choices = browse::choices(&self.genres);
        self.in_force(&choices).map_or_else(Vec::new, |at| {
            browse::answering(&self.genres, &choices[at], &self.filter)
        })
    }

    /// The first page of the filter in force.
    fn load(&mut self, cx: &mut Context<Self>) {
        self.grid.set_films(Arc::from([]), cx);
        self.error = None;
        self.loading = true;
        self.listed = true;
        self.stalled = 0;
        self.sources = self
            .catalogs()
            .into_iter()
            .map(|catalog| Source {
                catalog,
                skip: 0,
                more: true,
            })
            .collect();
        if self.sources.is_empty() {
            self.load_known(cx);
        } else {
            self.load_more(cx);
        }
        cx.notify();
    }

    /// No catalog filters by this genre: show what is already here of it.
    fn load_known(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let Some(services) = state.services.clone() else {
            return;
        };
        let mut known = services.known_films(state.account.installed.clone());
        self.request = Some(cx.spawn(async move |entity, cx| {
            let found = (&mut known.0).await.unwrap_or_default();
            let _ = entity.update(cx, |explore, cx| {
                let genre = explore.filter.genre.as_deref();
                let films = browse::of_genre(&found, genre, explore.filter.kind);
                explore.grid.set_films(films.into(), cx);
                explore.loading = false;
                cx.notify();
            });
        }));
    }

    /// The next page of every catalog that has one, added together, so no card moves once it is
    /// on screen. The first page waits `TOGETHER` for a slow catalog, whose films then go after
    /// the ones shown.
    fn load_more(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let Some(services) = state.services.clone() else {
            return;
        };
        let asked = (0..self.sources.len())
            .filter(|&at| self.sources[at].more)
            .collect::<Vec<_>>();
        let picks = asked
            .iter()
            .map(|&at| (self.sources[at].catalog.clone(), self.sources[at].skip))
            .collect::<Vec<_>>();
        let installed = state.account.installed.clone();
        let (job, mut receiver) = services.browse(installed, picks, self.filter.genre.clone());
        let first = self.grid.is_empty();
        let had = self.grid.len();
        self.loading = true;
        self.request = Some(cx.spawn(async move |entity, cx| {
            let _job = job;
            let mut pages: Vec<Option<Vec<FilmDetails>>> = vec![None; asked.len()];
            let mut failure = None;
            // Films on screen that a catalog has since replaced with newer ones.
            let mut outdated = false;
            let mut patience = futures::future::pending().boxed();
            loop {
                let event = match select(receiver.next(), &mut patience).await {
                    Either::Left((Some(event), _)) => Some(event),
                    Either::Left((None, _)) => break,
                    Either::Right(_) => None,
                };
                let late = event.is_none();
                let updated = entity.update(cx, |explore, cx| {
                    match event {
                        Some((
                            index,
                            ResourceEvent::CacheHit(page) | ResourceEvent::Fresh(page),
                        )) => {
                            let source = &mut explore.sources[asked[index]];
                            source.skip = page.skip;
                            source.more = page.has_more;
                            let films = page.films.to_vec();
                            outdated |= pages[index].as_ref().is_some_and(|had| *had != films);
                            pages[index] = Some(films);
                        }
                        Some((_, ResourceEvent::Failed(kind))) => failure = Some(kind),
                        None => {}
                    }
                    if first
                        && explore.grid.is_empty()
                        && (late || pages.iter().all(Option::is_some))
                    {
                        explore.add(&pages, cx);
                        outdated = false;
                    }
                });
                if updated.is_err() {
                    return;
                }
                if late {
                    patience = futures::future::pending().boxed();
                } else if first && pages.iter().flatten().count() == 1 {
                    patience = cx.background_executor().timer(TOGETHER).boxed();
                }
            }
            let _ = entity.update(cx, |explore, cx| {
                explore.loading = false;
                // Newer films take their place only while nobody has moved among the old ones.
                let at_top = f32::from(explore.scroll.offset().y) > -1.0;
                if first && outdated && at_top && explore.grid.resting() {
                    let films =
                        browse::interleave(&[], &pages.iter().flatten().collect::<Vec<_>>());
                    explore.grid.set_films(films.into(), cx);
                } else {
                    explore.add(&pages, cx);
                }
                let added = explore.grid.len() - had;
                if added == 0 {
                    explore.error = failure.map(|kind| match kind {
                        FailureKind::Offline => "Can't load these titles. Check your connection.",
                        FailureKind::Timeout => "Loading these titles took too long. Try again.",
                        _ => "Could not load these titles. Try again.",
                    });
                }
                if failure.is_none() {
                    settle(&mut explore.sources, &mut explore.stalled, added);
                }
                cx.notify();
            });
        }));
    }

    /// Puts what `pages` have beyond the grid's films after them.
    fn add(&mut self, pages: &[Option<Vec<FilmDetails>>], cx: &mut Context<Self>) {
        let pages = pages.iter().flatten().collect::<Vec<_>>();
        let next = browse::interleave(&self.grid.films, &pages);
        if !next.is_empty() {
            let films = [&self.grid.films[..], &next].concat();
            self.grid.set_films(films.into(), cx);
            cx.notify();
        }
    }

    /// Whether nothing shows yet but the catalogs have further pages to try.
    fn continuing(&self) -> bool {
        self.error.is_none() && self.grid.is_empty() && self.sources.iter().any(|s| s.more)
    }

    /// Who directed the films saved here, then of a few more pages the addons list.
    fn find_directors(&mut self, retry: bool, cx: &mut Context<Self>) {
        if !self.discovery.wanted(retry) {
            return;
        }
        let state = self.state.read(cx);
        let Some(services) = state.services.clone() else {
            return;
        };
        let addons = state.account.installed.clone();
        let home = state
            .catalog
            .page
            .as_ref()
            .map(|page| page.films.to_vec())
            .unwrap_or_default();
        let films = |genre: Option<&str>| {
            self.genres
                .catalogs
                .iter()
                .filter(|offered| offered.catalog.kind == Kind::Movie && offered.answers(genre))
                .map(|offered| (offered.catalog.clone(), 0))
                .collect::<Vec<_>>()
        };
        let whole = films(None).into_iter().take(DIRECTOR_CATALOGS).collect();
        let asks = std::iter::once((whole, None)).chain(DIRECTOR_GENRES.into_iter().map(|genre| {
            let first = films(Some(genre)).into_iter().take(1).collect();
            (first, Some(genre.to_owned()))
        }));
        let (jobs, pages): (Vec<Job<()>>, Vec<_>) = asks
            .filter(|(picks, _): &(Vec<_>, _)| !picks.is_empty())
            .map(|(picks, genre)| services.browse(addons.clone(), picks, genre))
            .unzip();
        let mut saved = services.known_films(addons);
        let generation = self.discovery.restart();
        self.finding = true;
        self.discovery.patience = Some(cx.spawn(async move |entity, cx| {
            cx.background_executor().timer(PATIENCE).await;
            let _ = entity.update(cx, |explore, cx| {
                explore.discovery.late = true;
                explore.add_directors(cx);
            });
        }));
        self.discovery.task = Some(cx.spawn(async move |entity, cx| {
            let _jobs = jobs;
            let mut found = (&mut saved.0).await.unwrap_or_default();
            found.extend(home);
            let add = |found: Vec<FilmDetails>, done: bool| {
                move |explore: &mut Self, cx: &mut Context<Self>| {
                    if !explore.discovery.add(generation, found) {
                        return;
                    }
                    explore.finding = !done;
                    explore.add_directors(cx);
                }
            };
            if entity.update(cx, add(found, false)).is_err() {
                return;
            }
            let mut pages = futures::stream::select_all(pages);
            while let Some((_, event)) = pages.next().await {
                if let ResourceEvent::CacheHit(page) | ResourceEvent::Fresh(page) = event
                    && entity.update(cx, add(page.films.to_vec(), false)).is_err()
                {
                    return;
                }
            }
            let _ = entity.update(cx, add(vec![], true));
        }));
    }

    /// Shows the directors once there are enough or the wait for them is over. Those on screen
    /// keep their places, and ones found later go after them, unless the list is by name.
    fn add_directors(&mut self, cx: &mut Context<Self>) {
        let found = filmography::directors(&self.discovery.known, self.sort);
        if self.directors.is_empty() {
            let ready = !self.finding || self.discovery.late || found.len() >= ENOUGH_DIRECTORS;
            if ready {
                self.directors = found;
            }
        } else if self.sort == DirectorSort::Name {
            self.directors = found;
        } else {
            self.directors = filmography::join(&self.directors, found);
        }
        cx.notify();
    }

    fn list_directors(&mut self, cx: &mut Context<Self>) {
        self.directors = filmography::directors(&self.discovery.known, self.sort);
        cx.notify();
    }

    fn pick_tab(&mut self, tab: ExploreTab, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab == tab && self.director.is_none() {
            return;
        }
        // One director's films are a page of their own, so leaving them goes back to the rest.
        if self.director.is_some() {
            let route = Route::Explore {
                tab,
                genre: None,
                director: None,
            };
            let _ = self
                .shell
                .update(cx, |shell, cx| shell.leave_for(route, window, cx));
            return;
        }
        self.tab = tab;
        self.menu.set_open(false);
        self.scroll.set_offset(point(px(0.0), px(0.0)));
        self.retitle(cx);
        self.load_tab(cx);
        cx.notify();
    }

    /// `None` is every genre; the series pill is a kind, not a genre.
    fn pick_genre(&mut self, genre: Option<String>, series: bool, cx: &mut Context<Self>) {
        let by_series = self.filter.genre.is_none() && self.filter.kind == Some(Kind::Series);
        self.filter.kind = match (series, &genre) {
            (true, _) => Some(Kind::Series),
            // Films or series only, chosen in the menu, holds from one genre to the next.
            (false, Some(_)) if !by_series => self.filter.kind,
            _ => None,
        };
        self.filter.genre = genre;
        self.retitle(cx);
        self.scroll.set_offset(point(px(0.0), px(0.0)));
        self.load(cx);
    }

    /// Record the filter on the history entry, so Back returns to it.
    fn retitle(&self, cx: &mut Context<Self>) {
        let films = self.tab == ExploreTab::FilmsAndSeries;
        let series = (self.filter.kind == Some(Kind::Series)).then(|| Route::SERIES.to_owned());
        let route = Route::Explore {
            tab: self.tab,
            genre: self.filter.genre.clone().or(series).filter(|_| films),
            director: self.director.clone(),
        };
        let id = self.id;
        let _ = self.shell.update(cx, |shell, _| shell.retitle(id, route));
    }

    /// Every pill: its label, whether it is in force, and the genre it sets.
    fn filters(&self) -> Vec<(String, bool, Option<String>, bool)> {
        let picked = self.filter.genre.as_deref().map(genre_key);
        let series = self.filter.kind == Some(Kind::Series);
        let mut pills = vec![
            ("All".to_owned(), picked.is_none() && !series, None, false),
            (
                Route::SERIES.to_owned(),
                picked.is_none() && series,
                None,
                true,
            ),
        ];
        // A film can carry a genre no catalog offers; it is still the one showing.
        if let Some(genre) = &self.filter.genre
            && !self
                .genres
                .names
                .iter()
                .any(|name| Some(genre_key(name)) == picked)
        {
            pills.push((genre.clone(), true, Some(genre.clone()), false));
        }
        pills.extend(self.genres.names.iter().map(|name| {
            let selected = Some(genre_key(name)) == picked;
            (name.clone(), selected, Some(name.clone()), false)
        }));
        pills
    }

    fn filter_row(
        &mut self,
        width: f32,
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let filters = self.filters();
        self.pills.resize_with(filters.len(), || cx.focus_handle());
        let pills = filters
            .into_iter()
            .enumerate()
            .map(|(index, (label, selected, genre, series))| {
                tab_strip::pill(
                    ("explore-filter", index),
                    index,
                    &label,
                    selected,
                    &self.pill_slide,
                    &self.pills[index],
                    view,
                    window,
                )
                .on_click(cx.listener(move |explore, _, _, cx| {
                    explore.pick_genre(genre.clone(), series, cx)
                }))
            })
            .collect::<Vec<_>>();
        tab_strip::pills(
            "explore-filters",
            "Genres",
            width,
            view,
            &self.pill_slide,
            window,
            pills,
        )
    }

    /// The control at the end of its own row, in the same place on both tabs.
    fn control_row(&self, view: ViewSettings, window: &Window, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .justify_end()
            .child(self.control(view, window, cx))
    }

    /// What the page says when there is nothing to list, with the way out.
    fn problem(&self, view: ViewSettings, cx: &mut Context<Self>) -> Option<Div> {
        let films = self.tab == ExploreTab::FilmsAndSeries;
        let (message, label): (String, &'static str) = if films {
            match self.error {
                Some(error) => (error.into(), "Try again"),
                None if self.loading || self.continuing() || !self.grid.is_empty() => return None,
                None => {
                    let what = self.filter.genre.as_deref().unwrap_or("this catalog");
                    (format!("No titles found in {what}."), "Show all")
                }
            }
        } else if let (Some(name), Some(of)) = (&self.director, &self.filmography) {
            if of.read(cx).loading() || !self.grid.is_empty() {
                return None;
            }
            let message = format!("Your addons list no films by {name}.");
            (message, "Show all directors")
        } else {
            if self.finding || !self.directors.is_empty() {
                return None;
            }
            (
                "No directors found. Check your connection.".into(),
                "Try again",
            )
        };
        Some(
            EmptyState {
                message,
                label,
                theme: view.theme,
                focus: &self.retry,
                active: view.active,
                keyboard: view.keyboard,
            }
            .render(cx.listener(move |explore, _, window, cx| match label {
                "Show all" => explore.pick_genre(None, false, cx),
                "Show all directors" => explore.pick_tab(ExploreTab::Directors, window, cx),
                _ if films && !explore.grid.is_empty() => {
                    explore.error = None;
                    explore.stalled = 0;
                    explore.load_more(cx);
                }
                _ if !films => explore.find_directors(true, cx),
                _ => explore.load(cx),
            })),
        )
    }

    /// Whether the grid lists films, rather than directors.
    fn lists_films(&self) -> bool {
        self.tab == ExploreTab::FilmsAndSeries || self.director.is_some()
    }

    /// Runs `then` once `film` has an id addons know, unless the page was left meanwhile.
    fn open_with(
        &mut self,
        film: FilmDetails,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, FilmDetails, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let Some(of) = self.filmography.clone() else {
            return then(self, film, window, cx);
        };
        self.opening = filmography::with_addon_id(
            self,
            &of,
            film,
            window,
            cx,
            move |explore, film, window, cx| {
                let current = explore
                    .shell
                    .upgrade()
                    .is_some_and(|shell| shell.read(cx).is_current(explore.id));
                cx.notify();
                if filmography::resolved(&mut explore.opening, current) {
                    then(explore, film, window, cx);
                }
            },
        );
    }
}

impl GridHost for Explore {
    fn film_grid(&mut self) -> &mut FilmGrid {
        &mut self.grid
    }
    fn previews_blocked(&self) -> bool {
        self.menu.open
    }
    fn focus_card(
        &mut self,
        index: usize,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = grid_page::settings(&self.shell, self.id, window, cx);
        let col = view.column();
        let last = self.grid.len().saturating_sub(1);
        if !forward && index == 0 {
            self.scroll.set_offset(point(px(0.0), px(0.0)));
            if self.director.is_some() {
                self.profile.focus(window, cx);
            } else {
                self.menu.trigger.focus(window, cx);
            }
        } else if forward && index >= last {
            self.scroll.set_offset(point(px(0.0), px(0.0)));
            let _ = self
                .shell
                .update(cx, |shell, cx| shell.focus_sidebar(window, cx));
        } else {
            let next = if forward { index + 1 } else { index - 1 };
            let y = self.top.content() + FilmGrid::row_top(next, col);
            reveal(&self.scroll, y, Grid::fit(col).height(), view.height);
            if let Some(card) = self.grid.focus(next) {
                card.focus(window, cx);
            }
        }
        cx.stop_propagation();
        cx.notify();
    }
    fn hover_card(&mut self, index: usize, window: &Window, cx: &mut Context<Self>) {
        if let Some(of) = &self.filmography {
            if let Some(film) = self.grid.films.get(index) {
                filmography::warm(of, film, cx);
            }
        }
        crate::prefetch::hovered(&self.state, &self.grid.films, index, window, cx);
    }
    fn open_film(&mut self, film: FilmDetails, window: &mut Window, cx: &mut Context<Self>) {
        self.open_with(film, window, cx, |explore, film, window, cx| {
            super::home::open_film(&explore.state, &explore.shell, film, window, cx);
        });
    }
    fn zoom_film(
        &mut self,
        film: FilmDetails,
        mut card: CardArt,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_with(film, window, cx, |explore, film, window, cx| {
            card.film.id.clone_from(&film.id);
            super::home::zoom_film(&explore.state, &explore.shell, film, card, window, cx);
        });
    }
    fn follow(&mut self, route: Route, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self
            .shell
            .update(cx, |shell, cx| shell.navigate(route, window, cx));
    }
    fn play_film(&mut self, film: FilmDetails, window: &mut Window, cx: &mut Context<Self>) {
        self.open_with(film, window, cx, |explore, film, window, cx| {
            super::home::play_film(&explore.state, &explore.shell, film, None, window, cx);
        });
    }
}

impl Render for Explore {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = grid_page::settings(&self.shell, self.id, window, cx);
        let theme = view.theme;
        let col = view.column();
        grid_page::land(
            &mut self.grid,
            &mut self.arrived,
            (&self.top, &self.scroll),
            view,
            window,
            cx,
        );
        if view.active {
            self.images.update(cx, |images, _| images.begin_frame());
        }
        let tabs = [
            ("Films & Series", ExploreTab::FilmsAndSeries),
            ("Directors", ExploreTab::Directors),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (label, tab))| {
            tab_strip::tab(
                ("explore-tab", index),
                index,
                &browse_title(label),
                self.tab == tab,
                &self.tab_slide,
                &self.tabs[index],
                view,
                window,
            )
            .on_click(cx.listener(move |explore, _, window, cx| explore.pick_tab(tab, window, cx)))
        })
        .collect::<Vec<_>>();
        let strip = tab_strip::strip(
            "explore-tabs",
            "Explore by",
            col.width,
            view,
            &self.tab_slide,
            window,
            tabs,
        );
        let controls = match (self.tab, self.director.clone()) {
            (ExploreTab::FilmsAndSeries, _) => div()
                .flex()
                .flex_col()
                .gap(space::MD)
                .child(self.filter_row(col.width, view, window, cx))
                .child(self.control_row(view, window, cx)),
            (ExploreTab::Directors, None) => self.control_row(view, window, cx),
            (ExploreTab::Directors, Some(name)) => self.director_filter(&name, view, window, cx),
        };
        let loading = match (self.tab, &self.filmography) {
            (ExploreTab::FilmsAndSeries, _) => self.loading || self.continuing(),
            (ExploreTab::Directors, Some(of)) => of.read(cx).loading(),
            (ExploreTab::Directors, None) => self.finding,
        };
        let mut section = div()
            .in_column(col)
            .page_ends()
            .relative()
            .children(
                (self.loading && self.tab == ExploreTab::FilmsAndSeries && !self.grid.is_empty())
                    .then(|| crate::film_grid::loading_more(view)),
            )
            .child(page_header_tabs(view.width, "Explore", strip))
            .child(div().mt(space::LG).child(controls))
            .child(div().h(space::LG));
        section = section.child(self.top.marker(&self.scroll));
        if self.lists_films() {
            if loading || !self.grid.is_empty() {
                let services = self.state.read(cx).services.clone();
                let images = self.images.clone();
                let offset = self.top.offset(&self.scroll);
                self.grid.quiet = self.state.read(cx).catalog.quiet.clone();
                self.grid.sync_rating();
                section = section.child(self.grid.render_rows(
                    offset,
                    loading,
                    view,
                    &images,
                    services.as_ref(),
                    window,
                    cx,
                ));
            }
        } else if loading || !self.directors.is_empty() {
            section = section.child(self.directors_grid(view, window, cx));
        }
        section = section.children(self.problem(view, cx));
        // A failed page shows its alert instead of retrying on every frame.
        if self.tab == ExploreTab::FilmsAndSeries
            && !self.loading
            && self.error.is_none()
            && self.sources.iter().any(|source| source.more)
            && view.active
            && (self.grid.is_empty() || crate::film_grid::near_end(&self.scroll, view.height))
        {
            cx.on_next_frame(window, |explore, _, cx| {
                if !explore.loading {
                    explore.load_more(cx);
                }
            });
        }
        if view.active {
            self.images
                .update(cx, |images, cx| images.finish_frame(window, cx));
        }
        if self.grid.moving(view.reduced)
            || self.menu.moving(Instant::now(), view.reduced)
            || (!view.reduced && view.active && self.images.read(cx).moving())
        {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
            window.request_animation_frame();
        } else if self.grid.trailer_playing() {
            self.trailer_pacer
                .wake(window, cx, |view: &mut Self| &mut view.trailer_pacer);
        }
        let status = match (self.opening.is_some(), loading, self.lists_films()) {
            (true, ..) => "Finding this film in your addons",
            (_, true, true) => "Loading titles",
            (_, true, false) => "Finding directors",
            _ => "",
        };
        div()
            .id(("explore-scroll", self.id))
            .size_full()
            .overflow_y_scroll()
            .restrict_scroll_to_axis()
            .track_scroll(&self.scroll)
            .on_scroll(cx.listener(|_, _, _, cx| cx.notify()))
            .bg(theme.canvas)
            .text_color(theme.ink)
            .child(crate::theme::keep_focus_in_view(&self.scroll, section))
            .child(crate::home_layout::footer())
            .child(crate::a11y::status("explore-status", status.into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source() -> [Source; 1] {
        let catalog = CatalogRef {
            addon: serde_json::from_value("addon#1".into()).unwrap(),
            catalog_id: "top".into(),
            name: "Popular".into(),
            kind: Kind::Movie,
        };
        [Source {
            catalog,
            skip: 0,
            more: true,
        }]
    }

    #[test]
    fn repeated_batches_that_add_nothing_close_the_catalogs() {
        let (mut sources, mut stalled) = (source(), 0);
        for _ in 1..STALL_LIMIT {
            settle(&mut sources, &mut stalled, 0);
        }
        settle(&mut sources, &mut stalled, 3);
        for _ in 1..STALL_LIMIT {
            settle(&mut sources, &mut stalled, 0);
        }
        assert!(sources[0].more, "progress starts the count again");
        settle(&mut sources, &mut stalled, 0);
        assert!(!sources[0].more);
    }

    #[test]
    fn a_retry_searches_again_though_films_are_known() {
        let mut discovery = Discovery::default();
        assert!(discovery.wanted(false));
        assert!(discovery.add(0, crate::fixtures::films()));
        assert!(!discovery.wanted(false), "a tab switch keeps them");
        assert!(discovery.wanted(true));
    }

    #[test]
    fn a_replaced_search_cannot_bring_back_old_films() {
        let mut discovery = Discovery::default();
        let old = discovery.restart();
        let new = discovery.restart();
        assert!(!discovery.add(old, crate::fixtures::films()));
        assert!(discovery.known.is_empty());
        assert!(discovery.add(new, crate::fixtures::films()));
    }
}
