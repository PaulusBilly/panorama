//! A festival or award's films, one edition at a time, from MUBI: its cover and white logo over
//! a row of years, then the film grid. MUBI's films carry no addon id, so opening one searches
//! the addons for it by title and year, and falls back to Search with the title typed in.
use crate::a11y::Spoken;
use crate::theme::Place;
use crate::theme::space;
use crate::{
    app::AppShell,
    app_state::AppState,
    args::Args,
    button::{Button, Icon},
    film_card,
    film_grid::{DWELL, FilmGrid, GridHost, reveal},
    home_layout::{Grid, ViewSettings},
    image_cache::ImageCache,
    prefetch::INTENT,
    router::Route,
    theme::{
        Typography,
        scrim::{Edge, scrim},
        typography::TITLE,
    },
    ui::empty_state::EmptyState,
    zoom::CardArt,
};
use futures::{FutureExt, StreamExt, channel::oneshot, future::Shared};
use gpui::{
    Context, Entity, FocusHandle, ObjectFit, ScrollHandle, StyledImage, Subscription, Task,
    WeakEntity, Window, div, img, point, prelude::*, px, relative,
};
use panorama_core::{
    addons::{FilmDetails, Kind, ResourceEvent},
    credits::{AwardResult, fold_name as fold},
    mubi::{Festival as Event, FestivalFilm},
};
use std::{collections::HashMap, sync::Arc};

/// Height of the darker foot of the hero, behind the years.
const YEARS_SCRIM: f32 = 160.0;
/// The festival's white logo is drawn inside this box, as large as MUBI's.
const LOGO: (f32, f32) = (360.0, 140.0);
const GRID_GAP: f32 = 56.0;

/// What to do with a lookup's answer, once a card waiting on it was clicked.
struct Then {
    play: bool,
    card: Option<CardArt>,
    window: gpui::AnyWindowHandle,
}

struct Lookup {
    index: usize,
    /// Open (`false`) or play (`true`) once found; `None` for a lookup started on hover.
    then: Option<Then>,
    /// Dropped by a click, which ends a hover's pauses.
    _unclicked: Option<oneshot::Sender<()>>,
    _task: Task<()>,
}

pub struct Festival {
    shell: WeakEntity<AppShell>,
    state: Entity<AppState>,
    /// History entry.
    id: u64,
    slug: String,
    /// The edition shown; `None` until the event says which is newest.
    year: Option<i32>,
    event: Option<Event>,
    films: Vec<FestivalFilm>,
    next_page: Option<u32>,
    loading: bool,
    error: Option<&'static str>,
    /// Each film's result at this edition, by MUBI film id.
    results: HashMap<u64, (AwardResult, Option<String>)>,
    /// The addon lookup in flight: started on hover, so a click usually finds it done.
    lookup: Option<Lookup>,
    /// Cards already found in the addons.
    found: HashMap<usize, FilmDetails>,
    grid: FilmGrid,
    trailer_pacer: crate::trailer_preview::TrailerPacer,
    scroll: ScrollHandle,
    images: Entity<ImageCache>,
    back: FocusHandle,
    retry: FocusHandle,
    years: Vec<FocusHandle>,
    year_slide: crate::tab_strip::Slide,
    request: Option<Task<()>>,
    _images: Subscription,
    _state: Subscription,
    _shell: Option<Subscription>,
}

impl Festival {
    pub fn new(
        shell: WeakEntity<AppShell>,
        state: Entity<AppState>,
        args: Args,
        id: u64,
        slug: String,
        year: Option<i32>,
        cx: &mut Context<Self>,
    ) -> Self {
        let images = state.read(cx).images.clone();
        let image_observer = cx.observe(&images, |_, _, cx| cx.notify());
        // A preview's quality arrives with the source lookup.
        let state_observer = cx.observe(&state, |_, _, cx| cx.notify());
        let shell_observer = shell
            .upgrade()
            .map(|shell| cx.observe(&shell, |_, _, cx| cx.notify()));
        let mut festival = Self {
            shell,
            state,
            id,
            slug,
            year,
            event: None,
            films: vec![],
            next_page: None,
            loading: true,
            error: None,
            results: HashMap::new(),
            lookup: None,
            found: HashMap::new(),
            grid: FilmGrid::new(args.hover_first_card, cx),
            trailer_pacer: Default::default(),
            scroll: ScrollHandle::new(),
            images,
            back: cx.focus_handle(),
            retry: cx.focus_handle(),
            years: vec![],
            year_slide: Default::default(),
            request: None,
            _images: image_observer,
            _state: state_observer,
            _shell: shell_observer,
        };
        festival.load(cx);
        festival
    }

    /// The event, then the first page of the edition; the event alone when it has no editions.
    fn load(&mut self, cx: &mut Context<Self>) {
        let Some(services) = self.state.read(cx).services.clone() else {
            return;
        };
        let Some(mubi) = services.mubi.clone() else {
            self.loading = false;
            self.error = Some("Festivals need a connection to MUBI.");
            cx.notify();
            return;
        };
        self.loading = true;
        self.error = None;
        let known = self.event.clone();
        let (slug, year) = (self.slug.clone(), self.year);
        let mut job = crate::services::Job(services.runtime.spawn(async move {
            let event = match known {
                Some(event) => event,
                None => mubi.festival(&slug).await?,
            };
            let Some(year) = year.or_else(|| event.years.first().copied()) else {
                return Ok((event, None, None));
            };
            let (page, results) = futures::join!(
                mubi.festival_films(event.event.id, year, 1),
                mubi.festival_results(event.event.id, year),
            );
            // Without results the cards show no notes, rather than the page failing.
            Ok((
                event,
                Some(year),
                Some((page?, results.unwrap_or_default())),
            ))
        }));
        self.request = Some(cx.spawn(async move |entity, cx| {
            let result = (&mut job.0)
                .await
                .unwrap_or(Err(panorama_core::credits::CreditsError::Network));
            let _ = entity.update(cx, |festival, cx| {
                festival.loading = false;
                match result {
                    Ok((event, year, page)) => {
                        festival
                            .years
                            .resize_with(event.years.len(), || cx.focus_handle());
                        festival.event = Some(event);
                        festival.year = year;
                        festival.retitle(cx);
                        festival.films.clear();
                        festival.next_page = None;
                        if let Some((page, results)) = page {
                            festival.results = results;
                            festival.append(page, cx);
                        }
                    }
                    Err(_) => festival.error = Some("Could not load this festival. Try again."),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn load_more(&mut self, cx: &mut Context<Self>) {
        let (Some(page), Some(year), Some(event)) = (self.next_page, self.year, &self.event) else {
            return;
        };
        if self.loading {
            return;
        }
        let Some(services) = self.state.read(cx).services.clone() else {
            return;
        };
        let Some(mubi) = services.mubi.clone() else {
            return;
        };
        let event = event.event.id;
        self.loading = true;
        let mut job = crate::services::Job(
            services
                .runtime
                .spawn(async move { mubi.festival_films(event, year, page).await }),
        );
        self.request = Some(cx.spawn(async move |entity, cx| {
            let result = (&mut job.0)
                .await
                .unwrap_or(Err(panorama_core::credits::CreditsError::Network));
            let _ = entity.update(cx, |festival, cx| {
                festival.loading = false;
                match result {
                    Ok(page) => festival.append(page, cx),
                    Err(_) => festival.error = Some("Could not load more films. Try again."),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn append(&mut self, page: panorama_core::mubi::FestivalPage, cx: &mut Context<Self>) {
        self.next_page = page.next_page;
        self.films.extend(page.films.into_iter().map(|mut film| {
            film.result = film.id.and_then(|id| self.results.get(&id).cloned());
            film
        }));
        let films: Arc<[FilmDetails]> = self
            .films
            .iter()
            .enumerate()
            .map(|(index, film)| details(index, film))
            .collect();
        let notes: Arc<[Option<String>]> = self.films.iter().map(note).collect();
        self.grid.set_films_with_notes(films, notes, cx);
    }

    fn pick_year(&mut self, year: i32, cx: &mut Context<Self>) {
        if self.year == Some(year) && self.error.is_none() {
            return;
        }
        self.year = Some(year);
        self.lookup = None;
        self.found.clear();
        self.results.clear();
        self.films.clear();
        self.next_page = None;
        self.grid.set_films(Arc::from([]), cx);
        self.retitle(cx);
        self.load(cx);
    }

    /// Record the edition on the history entry, so Back returns to it.
    fn retitle(&self, cx: &mut Context<Self>) {
        let (id, slug, year) = (self.id, self.slug.clone(), self.year);
        let _ = self.shell.update(cx, |shell, _| {
            shell.retitle(id, Route::Festival { slug, year });
        });
    }

    /// Open or play the card's film once the addons have it; Search when none does. A click
    /// while its lookup runs only updates what happens when it lands.
    fn resolve(
        &mut self,
        index: usize,
        play: bool,
        card: Option<CardArt>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(found) = self.found.get(&index).cloned() {
            self.finish(index, Some(found), play, card, window, cx);
            return;
        }
        if !self
            .lookup
            .as_ref()
            .is_some_and(|lookup| lookup.index == index)
        {
            self.look_up(index, cx);
        }
        if let Some(lookup) = &mut self.lookup {
            lookup.then = Some(Then {
                play,
                card,
                window: window.window_handle(),
            });
            lookup._unclicked = None;
        }
        cx.notify();
    }

    /// Start finding card `index`'s film in the addons, replacing any lookup in flight.
    fn look_up(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(film) = self.films.get(index).cloned() else {
            return;
        };
        let state = self.state.read(cx);
        let Some(services) = state.services.clone() else {
            return;
        };
        let installed = state.account.installed.clone();
        let (unclicked, click) = oneshot::channel();
        let click = click.shared();
        // Both count from now, when the pointer arrived.
        let timers = cx.background_executor();
        let rest = pause(timers.timer(INTENT), click.clone());
        let dwell = pause(timers.timer(DWELL), click);
        let task = cx.spawn(async move |entity, cx| {
            let wanted = &film;
            let found = find(wanted, rest, dwell, |query, full| {
                let (job, receiver) = if full {
                    services.search(installed.clone(), query)
                } else {
                    services.search_each(installed.clone(), query)
                };
                first_match(wanted, job, receiver)
            })
            .await;
            let then = entity.update(cx, |festival, cx| {
                // A miss isn't kept: the next click asks again, with whatever addons are installed then.
                if let Some(found) = &found {
                    festival.found.insert(index, found.clone());
                }
                cx.notify();
                let lookup = festival.lookup.take_if(|lookup| lookup.index == index)?;
                lookup.then
            });
            if let Ok(Some(then)) = then {
                let _ = cx.update_window(then.window, |_, window, cx| {
                    let _ = entity.update(cx, |festival, cx| {
                        festival.finish(index, found, then.play, then.card, window, cx)
                    });
                });
            }
        });
        self.lookup = Some(Lookup {
            index,
            then: None,
            _unclicked: Some(unclicked),
            _task: task,
        });
    }

    /// The pointer is on a card: look its film up if it stays, so opening it is immediate.
    fn prefetch(&mut self, index: usize, cx: &mut Context<Self>) {
        let busy = self
            .lookup
            .as_ref()
            .is_some_and(|lookup| lookup.index == index || lookup.then.is_some());
        if !busy && !self.found.contains_key(&index) {
            self.look_up(index, cx);
        }
    }

    fn finish(
        &mut self,
        index: usize,
        found: Option<FilmDetails>,
        play: bool,
        card: Option<CardArt>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The user moved on while the addons answered; leave them where they are.
        let current = self
            .shell
            .upgrade()
            .is_some_and(|shell| shell.read(cx).is_current(self.id));
        if !current {
            return;
        }
        match found {
            Some(details) if play => {
                super::home::play_film(&self.state, &self.shell, details, None, window, cx)
            }
            Some(mut details) => match card {
                Some(card) => {
                    // The zoom lands on the page's backdrop, so the page keeps the card's still.
                    details.background = card.film.background.clone();
                    details.poster = card.film.poster.clone();
                    super::home::zoom_film(&self.state, &self.shell, details, card, window, cx)
                }
                None => super::home::open_film(&self.state, &self.shell, details, window, cx),
            },
            None => {
                let Some(query) = self.films.get(index).map(|film| film.title.clone()) else {
                    return;
                };
                let _ = self.shell.update(cx, |shell, cx| {
                    shell.navigate(Route::Search { query }, window, cx)
                });
            }
        }
        cx.notify();
    }

    fn opening(&self) -> bool {
        self.lookup
            .as_ref()
            .is_some_and(|lookup| lookup.then.is_some())
    }

    fn settings(&self, window: &Window, cx: &Context<Self>) -> ViewSettings {
        let (theme, active, keyboard, reduced) = self
            .shell
            .upgrade()
            .map(|shell| {
                let shell = shell.read(cx);
                (
                    shell.theme,
                    shell.is_current(self.id),
                    shell.keyboard_navigation,
                    shell.reduced_motion,
                )
            })
            .unwrap_or_default();
        ViewSettings {
            width: f32::from(window.viewport_size().width),
            height: f32::from(window.viewport_size().height),
            theme,
            active,
            keyboard,
            reduced,
        }
    }

    /// The cover fills a band this tall; the logo, title and years sit at its foot.
    fn hero_height(view: ViewSettings) -> f32 {
        (view.height * 0.62).clamp(420.0, 680.0)
    }

    fn grid_top(view: ViewSettings) -> f32 {
        Self::hero_height(view) + GRID_GAP
    }
}

/// Over once `time` has passed, or a click has dropped the other end of `click`.
async fn pause(time: impl Future<Output = ()>, click: Shared<oneshot::Receiver<()>>) {
    futures::future::select(std::pin::pin!(time), click).await;
}

/// The addons' result for `film`: each title's quick search after `rest`, then each title's
/// full one after `dwell`. `search` takes the title and whether to search in full.
async fn find<Answer: Future<Output = Option<FilmDetails>>>(
    film: &FestivalFilm,
    rest: impl Future<Output = ()>,
    dwell: impl Future<Output = ()>,
    search: impl Fn(String, bool) -> Answer,
) -> Option<FilmDetails> {
    rest.await;
    // An English title like "The Cry" is too common for an old film to make the first
    // page of results, so the original title ("Křik") is asked too.
    let queries = titles(film);
    for query in &queries {
        // The first addon to have it wins; the rest are not waited for.
        if let Some(found) = search(query.clone(), false).await {
            return Some(found);
        }
    }
    dwell.await;
    for query in &queries {
        // Some catalogs leave out the year; the full search fills it in before matching.
        if let Some(found) = search(query.clone(), true).await {
            return Some(found);
        }
    }
    None
}

/// The first search result that is `film`, reading `receiver` until one is or it ends.
async fn first_match(
    film: &FestivalFilm,
    _job: crate::services::Job<()>,
    mut receiver: futures::channel::mpsc::UnboundedReceiver<ResourceEvent<Vec<FilmDetails>>>,
) -> Option<FilmDetails> {
    while let Some(event) = receiver.next().await {
        match event {
            ResourceEvent::CacheHit(results) | ResourceEvent::Fresh(results) => {
                if let Some(found) = same_film(film, results) {
                    return Some(found);
                }
            }
            ResourceEvent::Failed(_) => return None,
        }
    }
    None
}

/// The titles to search for `film` by: MUBI's, then the original when it reads differently.
fn titles(film: &FestivalFilm) -> Vec<String> {
    let mut titles = vec![film.title.clone()];
    titles.extend(
        film.original_title
            .clone()
            .filter(|original| fold(original) != fold(&film.title)),
    );
    titles
}

/// An addon result that is the same film: the title folded equal and the year within one.
/// Anything less goes to Search, where the user picks, rather than opening a namesake.
fn same_film(film: &FestivalFilm, results: Vec<FilmDetails>) -> Option<FilmDetails> {
    let wanted: Vec<String> = titles(film).iter().map(|title| fold(title)).collect();
    let want = film.year?;
    results.into_iter().find(|result| {
        let named = [Some(result.name.as_str()), result.original_name.as_deref()]
            .into_iter()
            .flatten()
            .any(|name| wanted.contains(&fold(name)));
        let year = result.release_info.as_deref().and_then(release_year);
        named && year.is_some_and(|have| (want - have).abs() <= 1)
    })
}

/// The year a release line starts with: "2022", "2022-2023" or "2022-10-07".
pub(crate) fn release_year(info: &str) -> Option<i32> {
    info.trim().get(..4)?.parse().ok()
}

/// A MUBI film as a card. The id is a placeholder: opening a card resolves the real one.
fn details(index: usize, film: &FestivalFilm) -> FilmDetails {
    FilmDetails {
        id: format!("mubi-festival:{index}"),
        kind: Kind::Movie,
        name: film.title.clone(),
        original_name: None,
        release_info: film.year.map(|year| year.to_string()),
        released: None,
        runtime: film.minutes.map(|minutes| format!("{minutes} min")),
        genres: film.genres.clone(),
        description: film.synopsis.clone(),
        director: film.directors.clone(),
        origin_country: None,
        cast: vec![],
        people: vec![],
        poster: None,
        background: film.still.clone(),
        logo: None,
        imdb_rating: None,
        links: vec![],
        episodes: vec![],
    }
}

/// The prize won ("Grand Prix") over a card's title, or "Runner-up · Grand Prix" for lesser
/// results; nothing for a film that was only nominated, since a category alone reads as a win.
fn note(film: &FestivalFilm) -> Option<String> {
    let (result, category) = film
        .result
        .as_ref()
        .filter(|(result, _)| *result != AwardResult::Nominated)?;
    let label = crate::award_marks::result_label(*result);
    Some(match (result, category) {
        (AwardResult::Won, Some(category)) => category.clone(),
        (_, Some(category)) => format!("{label} · {category}"),
        (AwardResult::Selected, None) => "Official Selection".into(),
        (_, None) => label.into(),
    })
}

impl GridHost for Festival {
    fn film_grid(&mut self) -> &mut FilmGrid {
        &mut self.grid
    }
    fn focus_card(
        &mut self,
        index: usize,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = self.settings(window, cx);
        let col = view.column();
        let last = self.grid.len().saturating_sub(1);
        if !forward && index == 0 {
            self.scroll.set_offset(point(px(0.0), px(0.0)));
            let year = self
                .event
                .as_ref()
                .and_then(|event| event.years.iter().position(|year| Some(*year) == self.year));
            match year.and_then(|year| self.years.get(year)) {
                Some(handle) => handle.focus(window, cx),
                None => self.back.focus(window, cx),
            }
        } else if forward && index >= last {
            if self.next_page.is_some() {
                self.load_more(cx);
            } else {
                self.scroll.set_offset(point(px(0.0), px(0.0)));
                let _ = self
                    .shell
                    .update(cx, |shell, cx| shell.focus_sidebar(window, cx));
            }
        } else {
            let next = if forward { index + 1 } else { index - 1 };
            let y = Self::grid_top(view) + FilmGrid::row_top(next, col);
            reveal(&self.scroll, y, Grid::fit(col).height(), view.height);
            if let Some(card) = self.grid.focus(next) {
                card.focus(window, cx);
            }
        }
        cx.stop_propagation();
        cx.notify();
    }
    fn hover_card(&mut self, index: usize, _: &Window, cx: &mut Context<Self>) {
        self.prefetch(index, cx);
    }
    fn open_film(&mut self, film: FilmDetails, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = card_index(&film) {
            self.resolve(index, false, None, window, cx);
        }
    }
    fn zoom_film(
        &mut self,
        film: FilmDetails,
        card: CardArt,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = card_index(&film) {
            self.resolve(index, false, Some(card), window, cx);
        }
    }
    fn follow(&mut self, route: Route, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self
            .shell
            .update(cx, |shell, cx| shell.navigate(route, window, cx));
    }
    fn play_film(&mut self, film: FilmDetails, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = card_index(&film) {
            self.resolve(index, true, None, window, cx);
        }
    }
}

fn card_index(film: &FilmDetails) -> Option<usize> {
    film.id.strip_prefix("mubi-festival:")?.parse().ok()
}

impl Render for Festival {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.settings(window, cx);
        let theme = view.theme;
        let col = view.column();
        if view.active {
            self.images.update(cx, |images, _| images.begin_frame());
        }
        let services = self.state.read(cx).services.clone();
        let hero_height = Self::hero_height(view);
        let image = |url: Option<&url::Url>,
                     bounds: (f32, f32),
                     this: &mut Self,
                     cx: &mut Context<Self>| {
            let (url, services) = (url?, services.as_ref()?);
            if !view.active {
                return None;
            }
            this.images.update(cx, |images, cx| {
                images.request(url.as_str(), bounds, services, window, cx)
            })
        };
        let event = self.event.clone();
        let cover = image(
            event.as_ref().and_then(|event| event.event.cover.as_ref()),
            (view.width, hero_height),
            self,
            cx,
        );
        let logo = image(
            event.as_ref().and_then(|event| event.event.logo.as_ref()),
            LOGO,
            self,
            cx,
        );

        let mut hero = div()
            .relative()
            .w_full()
            .h(px(hero_height))
            .overflow_hidden()
            .bg(theme.artwork_empty);
        if let Some(cover) = cover {
            let fade = film_card::fade_in(&cover, view.reduced);
            // The cover scrolls with the hero at half speed, as Home's and a film's do; the
            // scrims stay with the hero, so its bottom always fades to black.
            let top = crate::hero::scrolled(&self.scroll);
            hero = hero.child(
                div()
                    .absolute()
                    .left_0()
                    .w_full()
                    .top(px(top - crate::hero::parallax(top, view.reduced)))
                    .h(px(hero_height))
                    .child(
                        crate::hero::cover(cover.image, (view.width, hero_height), false, 1.0)
                            .opacity(fade),
                    ),
            );
        }
        hero = hero
            .child(scrim(theme, Edge::Top, relative(0.3), 0.6))
            .child(scrim(theme, Edge::Left, relative(0.6), 0.85))
            .child(scrim(theme, Edge::Bottom, relative(0.55), 1.0))
            // Nearly black behind the years, whose row fades into the page at its ends.
            .child(scrim(theme, Edge::Bottom, px(YEARS_SCRIM), 1.0));

        let title = event.as_ref().map(|event| match self.year {
            Some(year) => format!("{} {year}", event.name),
            None => event.name.clone(),
        });
        let years = event
            .as_ref()
            .map(|event| event.years.clone())
            .unwrap_or_default();
        let tabs = years.iter().enumerate().map(|(index, &year)| {
            let handle = self.years.get(index).unwrap_or(&self.retry);
            crate::tab_strip::tab(
                ("festival-year", index),
                index,
                &year.to_string(),
                self.year == Some(year),
                &self.year_slide,
                handle,
                view,
                window,
            )
            .on_click(cx.listener(move |festival, _, _, cx| festival.pick_year(year, cx)))
        });
        let masthead = div()
            .absolute()
            .left(px(col.left))
            .bottom(px(0.0))
            .w(px(col.width))
            .flex()
            .flex_col()
            .items_start()
            .when_some(logo, |column, logo| {
                let fade = film_card::fade_in(&logo, view.reduced);
                // Sized to the logo's own shape, so it sits flush with the title's left edge.
                let size = logo.image.size(0);
                let aspect = size.width.0 as f32 / size.height.0.max(1) as f32;
                let width = LOGO.0.min(LOGO.1 * aspect);
                column.child(
                    img(logo.image)
                        .w(px(width))
                        .h(px(width / aspect))
                        .object_fit(ObjectFit::Contain)
                        .opacity(fade),
                )
            })
            .when_some(title, |column, title| {
                column.child(
                    TITLE
                        .apply(div())
                        .id("festival-title")
                        .titled(title.clone(), 1)
                        .mt(space::LG)
                        .text_color(theme.ink)
                        .child(title.clone()),
                )
            })
            .when(!years.is_empty(), |column| {
                column.child(div().mt(space::LG).child(crate::tab_strip::strip(
                    "festival-years",
                    "Editions",
                    col.width,
                    view,
                    &self.year_slide,
                    window,
                    tabs,
                )))
            });
        hero = hero.child(masthead).child(
            div()
                .absolute()
                .top(px(
                    crate::sidebar::LOGO_CENTER - crate::button::Size::Regular.height() * 0.5
                ))
                .left(px(col.left))
                .child(
                    Button::round("festival-back", Icon::ArrowLeft, "Back")
                        .focus(&self.back, view.keyboard)
                        .tab_stop(view.active)
                        .on_click(cx.listener(|festival, _, window, cx| {
                            let entry = festival.id;
                            let _ = festival.shell.update(cx, |shell, cx| {
                                shell.back(window, cx);
                                if shell.is_current(entry) {
                                    shell.go(crate::router::Destination::Home, window, cx);
                                }
                            });
                        })),
                ),
        );

        let mut section = div().in_column(col).page_ends().relative().children(
            (self.loading && !self.films.is_empty()).then(|| crate::film_grid::loading_more(view)),
        );
        if let Some(message) = self.error {
            section = section.child(
                EmptyState {
                    message: message.into(),
                    label: "Try Again",
                    theme,
                    focus: &self.retry,
                    active: view.active,
                    keyboard: view.keyboard,
                }
                .render(cx.listener(|festival, _, _, cx| {
                    if festival.films.is_empty() {
                        festival.load(cx);
                    } else {
                        festival.error = None;
                        festival.load_more(cx);
                    }
                })),
            );
        }
        if event.is_some() && self.films.is_empty() && !self.loading && self.error.is_none() {
            section = section.child(
                div()
                    .id("festival-empty")
                    .announced("MUBI lists no films for this edition.")
                    .label()
                    .text_color(theme.ink_muted)
                    .child("MUBI lists no films for this edition."),
            );
        } else if self.error.is_none() || !self.films.is_empty() {
            let top = -f32::from(self.scroll.offset().y);
            let offset = Self::grid_top(view) - top;
            let images = self.images.clone();
            self.grid.quiet = self.state.read(cx).catalog.quiet.clone();
            self.grid.sync_rating();
            section = section.child(self.grid.render_rows(
                offset,
                self.loading && self.films.is_empty(),
                view,
                &images,
                services.as_ref(),
                window,
                cx,
            ));
        }
        // A failed page shows its alert instead of retrying on every frame.
        if self.next_page.is_some()
            && !self.loading
            && self.error.is_none()
            && view.active
            && crate::film_grid::near_end(&self.scroll, view.height)
        {
            cx.on_next_frame(window, |festival, _, cx| festival.load_more(cx));
        }
        if view.active {
            self.images
                .update(cx, |images, cx| images.finish_frame(window, cx));
        }
        if self.loading
            || self.opening()
            || self.grid.moving(view.reduced)
            || (!view.reduced && view.active && self.images.read(cx).moving())
        {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
            window.request_animation_frame();
        } else if self.grid.trailer_playing() {
            self.trailer_pacer
                .wake(window, cx, |view: &mut Self| &mut view.trailer_pacer);
        }
        let status = match (self.opening(), self.loading) {
            (true, _) => "Finding this film in your addons".to_owned(),
            (false, true) => "Loading films".to_owned(),
            _ => String::new(),
        };
        div()
            .id(("festival-scroll", self.id))
            .size_full()
            .overflow_y_scroll()
            // Sideways swipes belong to the carousels; without this the page turns them
            // into vertical scrolling.
            .restrict_scroll_to_axis()
            .track_scroll(&self.scroll)
            .on_scroll(cx.listener(|_, _, _, cx| cx.notify()))
            .bg(theme.canvas)
            .text_color(theme.ink)
            .child(hero)
            .child(section)
            .child(crate::home_layout::footer())
            .child(crate::a11y::status("festival-status", status))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::future::LocalBoxFuture;
    use std::{cell::RefCell, rc::Rc};

    fn film(title: &str, year: Option<i32>) -> FestivalFilm {
        FestivalFilm {
            id: None,
            title: title.into(),
            original_title: None,
            year,
            directors: vec![],
            still: None,
            synopsis: None,
            minutes: None,
            genres: vec![],
            result: None,
        }
    }

    fn result(id: &str, name: &str, release: &str) -> FilmDetails {
        let mut film = details(0, &film(name, None));
        film.id = id.into();
        film.release_info = Some(release.into());
        film
    }

    #[test]
    fn a_festival_film_finds_its_addon_match() {
        let results = || {
            vec![
                result("tt1", "Aftersun", "2006"),
                result("tt2", "Aftersun: Revisited", "2022"),
                result("tt3", "Aftersun", "2022"),
            ]
        };
        let found = same_film(&film("Aftersun", Some(2022)), results());
        assert_eq!(found.map(|film| film.id).as_deref(), Some("tt3"));
        assert!(same_film(&film("Aftersun", Some(2015)), results()).is_none());
        assert!(same_film(&film("Aftersun", None), results()).is_none());
        // A same-year result under another title is not opened.
        let revisited = vec![result("tt2", "Aftersun: Revisited", "2022")];
        assert!(same_film(&film("Aftersun", Some(2022)), revisited).is_none());
    }

    #[test]
    fn an_old_film_is_found_by_its_original_title() {
        let mut cry = film("The Cry", Some(1963));
        cry.original_title = Some("Křik".into());
        assert_eq!(titles(&cry), ["The Cry", "Křik"]);
        // Cinemeta names it "Krik", 1964, and its English namesakes are other films.
        let results = vec![
            result("tt2", "The Cry", "2007"),
            result("tt0122574", "Krik", "1964"),
        ];
        let found = same_film(&cry, results);
        assert_eq!(found.map(|film| film.id).as_deref(), Some("tt0122574"));
        // An original that only differs in accents is not searched twice.
        let mut accent = film("Amelie", Some(2001));
        accent.original_title = Some("Amélie".into());
        assert_eq!(titles(&accent), ["Amelie"]);
    }

    type Signal = Shared<oneshot::Receiver<()>>;

    /// A hover's lookup with its timers and the addons run by hand. Every search finds
    /// nothing, once `answer` is dropped.
    struct Hover {
        unclicked: Option<oneshot::Sender<()>>,
        rested: Option<oneshot::Sender<()>>,
        dwelt: Option<oneshot::Sender<()>>,
        answer: Option<oneshot::Sender<()>>,
        /// Each search started, `true` for a full one.
        searches: Rc<RefCell<Vec<bool>>>,
        lookup: LocalBoxFuture<'static, Option<FilmDetails>>,
    }

    impl Hover {
        fn new() -> Self {
            let (unclicked, click) = oneshot::channel();
            let (rested, rest) = oneshot::channel::<()>();
            let (dwelt, dwell) = oneshot::channel::<()>();
            let (answer, answered) = oneshot::channel::<()>();
            let (click, answered): (Signal, Signal) = (click.shared(), answered.shared());
            let searches = Rc::new(RefCell::new(Vec::new()));
            let started = searches.clone();
            let lookup = async move {
                let rest = pause(rest.map(drop), click.clone());
                let dwell = pause(dwell.map(drop), click);
                find(&film("Close", Some(2022)), rest, dwell, |_, full| {
                    started.borrow_mut().push(full);
                    answered.clone().map(|_| None)
                })
                .await
            };
            Self {
                unclicked: Some(unclicked),
                rested: Some(rested),
                dwelt: Some(dwelt),
                answer: Some(answer),
                searches,
                lookup: lookup.boxed_local(),
            }
        }

        /// Run until it waits again; then the searches started so far.
        fn run(&mut self) -> Vec<bool> {
            let _ = (&mut self.lookup).now_or_never();
            self.searches.borrow().clone()
        }
    }

    #[test]
    fn sweeping_over_cards_searches_nothing() {
        let mut searches = Vec::new();
        let mut current = None;
        for _ in 0..5 {
            // Replacing the lookup drops the last card's before its pause is over.
            let hover = current.insert(Hover::new());
            assert!(hover.run().is_empty());
            searches.push(hover.searches.clone());
        }
        drop(current);
        assert!(searches.iter().all(|started| started.borrow().is_empty()));
    }

    #[test]
    fn a_click_during_the_pause_searches_at_once() {
        let mut hover = Hover::new();
        assert!(hover.run().is_empty());
        hover.unclicked.take();
        assert_eq!(hover.run(), [false]);
        // Nor does the full search wait for the card to lift.
        hover.answer.take();
        assert_eq!(hover.run(), [false, true]);
    }

    #[test]
    fn a_click_during_a_search_joins_it() {
        let mut hover = Hover::new();
        hover.rested.take();
        assert_eq!(hover.run(), [false]);
        hover.unclicked.take();
        assert_eq!(hover.run(), [false], "not started again");
        hover.answer.take();
        assert_eq!(hover.run(), [false, true]);
    }

    #[test]
    fn the_full_search_waits_for_the_pointer_to_stay() {
        let mut hover = Hover::new();
        hover.rested.take();
        hover.answer.take();
        assert_eq!(hover.run(), [false]);
        hover.dwelt.take();
        assert_eq!(hover.run(), [false, true]);
    }

    #[test]
    fn notes_and_card_ids() {
        let mut winner = film("Close", Some(2022));
        winner.result = Some((AwardResult::Won, Some("Grand Prix".into())));
        assert_eq!(note(&winner).as_deref(), Some("Grand Prix"));
        winner.result = Some((AwardResult::RunnerUp, Some("Golden Lion".into())));
        assert_eq!(note(&winner).as_deref(), Some("Runner-up · Golden Lion"));
        winner.result = Some((AwardResult::Selected, None));
        assert_eq!(note(&winner).as_deref(), Some("Official Selection"));
        winner.result = Some((AwardResult::Nominated, Some("Best Film".into())));
        assert_eq!(note(&winner), None);
        assert_eq!(note(&film("Close", None)), None);
        assert_eq!(card_index(&details(7, &winner)), Some(7));
        assert_eq!(release_year("2022-10-07"), Some(2022));
    }
}
