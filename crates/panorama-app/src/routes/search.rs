use crate::theme::Place;
use crate::theme::space;
use crate::{
    app::AppShell,
    app_state::{Account, AppState},
    args::Args,
    assets::Weighted,
    film_grid::{FilmGrid, GridHost, reveal, rows_moved},
    home_layout::{Grid, ViewSettings},
    image_cache::ImageCache,
    router::Route,
    tab_strip::{self, Slide},
    theme::Typography,
    ui::empty_state::EmptyState,
};
use futures::StreamExt;
use gpui::{
    Context, Entity, FocusHandle, Focusable, FontWeight, KeyDownEvent, ScrollHandle, Subscription,
    Task, WeakEntity, Window, div, point, prelude::*, px, relative, svg,
};
use gpui_component::input::{Input, InputEvent, InputState};
use panorama_core::{
    addons::{FailureKind, FilmDetails, ResourceEvent},
    stremio::Descriptor,
};
use std::{sync::Arc, time::Instant};

mod people;
use people::{Found, Tab};

/// Space above the field, level with the Addons title.
const TOP: f32 = space::px(crate::theme::layout::PAGE_TOP);
const FIELD_PAD: f32 = space::px(space::MD);
const STATUS: f32 = 16.0 + 20.0;
const GRID_GAP: f32 = space::px(space::XXL);
/// From the field's rule to under the tabs, which stand in the status line's place.
const TABS: f32 = space::px(space::LG) + tab_strip::COUNTED + 1.0;

pub struct Search {
    shell: WeakEntity<AppShell>,
    state: Entity<AppState>,
    id: u64,
    input: Entity<InputState>,
    /// Last submitted query; equals the route's query.
    query: String,
    grid: FilmGrid,
    /// The latest results, until [`Search::land`] puts them in the grid.
    arrived: Option<Arc<[FilmDetails]>>,
    trailer_pacer: crate::trailer_preview::TrailerPacer,
    /// Films opened lately, shown while the field is empty; read again each time the page shows.
    recent: Vec<FilmDetails>,
    /// How many recent films the grid holds, or `None` when it holds search results.
    showing_recent: Option<usize>,
    /// Whether `recent` was read for this visit; the store opens after the first frames.
    recent_read: bool,
    /// Nothing to show yet, and an addon may still answer.
    loading: bool,
    /// When the running search started, which sets the loader's phase.
    loading_since: Instant,
    error: Option<String>,
    request: Option<Task<()>>,
    scroll: ScrollHandle,
    images: Entity<ImageCache>,
    retry: FocusHandle,
    tab: Tab,
    /// The user chose `tab`, so an empty list no longer gives way to the other.
    picked: bool,
    tabs: [FocusHandle; 2],
    tab_slide: Slide,
    /// The cast and crew the query found.
    people: Found,
    people_focus: Vec<FocusHandle>,
    people_task: Option<Task<()>>,
    keyboard: bool,
    /// Inputs of the last request, so addon or account changes re-run it.
    asked: (Arc<[Descriptor]>, Account),
    _input: Subscription,
    _state: Subscription,
    _images: Subscription,
    _shell: Option<Subscription>,
}

impl Search {
    /// Mount with `query` in the field, searching at once when it is not empty.
    pub fn new(
        shell: WeakEntity<AppShell>,
        state: Entity<AppState>,
        args: Args,
        id: u64,
        query: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx);
            input.set_value(query.clone(), window, cx);
            input
        });
        let input_events = cx.subscribe_in(&input, window, |search, _, event, window, cx| {
            match event {
                InputEvent::PressEnter { .. } => search.submit(window, cx),
                // Recent films hide and return with the field's text.
                InputEvent::Change => cx.notify(),
                _ => {}
            }
        });
        let state_observer = cx.observe(&state, |search, state, cx| {
            let state = state.read(cx);
            if !search.query.is_empty()
                && (!Arc::ptr_eq(&search.asked.0, &state.account.installed)
                    || search.asked.1 != state.account.status)
            {
                search.load(cx);
            }
            // A preview's quality arrives with the source lookup.
            cx.notify();
        });
        let images = state.read(cx).images.clone();
        let image_observer = cx.observe(&images, |_, _, cx| cx.notify());
        let shell_observer = shell
            .upgrade()
            .map(|shell| cx.observe(&shell, |_, _, cx| cx.notify()));
        let mut search = Self {
            shell,
            state,
            id,
            input,
            query,
            grid: FilmGrid::new(args.hover_first_card, cx),
            arrived: None,
            trailer_pacer: Default::default(),
            recent: Vec::new(),
            showing_recent: None,
            recent_read: false,
            loading: false,
            loading_since: Instant::now(),
            error: None,
            request: None,
            scroll: ScrollHandle::new(),
            images,
            retry: cx.focus_handle(),
            tab: Tab::default(),
            picked: false,
            tabs: std::array::from_fn(|_| cx.focus_handle()),
            tab_slide: Slide::default(),
            people: Found::default(),
            people_focus: vec![],
            people_task: None,
            keyboard: args.focus_first_card,
            asked: (Arc::default(), Account::SignedOut),
            _input: input_events,
            _state: state_observer,
            _images: image_observer,
            _shell: shell_observer,
        };
        if !search.query.is_empty() {
            search.load(cx);
        }
        search.focus_field(window, cx);
        search
    }

    pub fn focus_field(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.focus_handle(cx).focus(window, cx);
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.input.read(cx).value().trim().to_string();
        if value.is_empty() {
            self.clear(window, cx);
            return;
        }
        // Enter again on the same words keeps what's there; only a failed search runs again.
        if !needs_search(
            &value,
            &self.query,
            self.request.is_some(),
            self.error.is_some(),
        ) {
            return;
        }
        self.record(value, cx);
        (self.tab, self.picked) = (Tab::default(), false);
        self.load(cx);
        self.scroll.set_offset(point(px(0.0), px(0.0)));
        self.focus_field(window, cx);
    }

    fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.record(String::new(), cx);
        self.request = None;
        self.people_task = None;
        self.people = Found::default();
        (self.tab, self.picked) = (Tab::default(), false);
        self.loading = false;
        self.error = None;
        self.arrived = None;
        self.grid.set_films(Arc::from([]), cx);
        self.showing_recent = None;
        self.focus_field(window, cx);
        cx.notify();
    }

    fn record(&mut self, query: String, cx: &mut Context<Self>) {
        self.query.clone_from(&query);
        let id = self.id;
        let _ = self.shell.update(cx, |shell, _| {
            shell.retitle(id, Route::Search { query });
        });
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        self.load_people(cx);
        let state = self.state.read(cx);
        self.asked = (
            state.account.installed.clone(),
            state.account.status.clone(),
        );
        let Some(services) = &state.services else {
            return;
        };
        let (job, mut receiver) =
            services.search(state.account.installed.clone(), self.query.clone());
        if !self.loading {
            self.loading_since = Instant::now();
        }
        self.loading = true;
        self.error = None;
        // Drop the previous query's cards so the loader shows this search is running.
        self.arrived = None;
        self.grid.set_films(Arc::from([]), cx);
        self.showing_recent = None;
        self.request = Some(cx.spawn(async move |entity, cx| {
            let _job = job;
            while let Some(event) = receiver.next().await {
                let updated = entity.update(cx, |search, cx| {
                    match event {
                        ResourceEvent::CacheHit(films) | ResourceEvent::Fresh(films) => {
                            let mut films = films
                                .into_iter()
                                .filter(|film| !film.name.trim().is_empty())
                                .collect::<Vec<_>>();
                            panorama_core::addons::only_released(&mut films);
                            // More may come after an empty list: details that give a film its
                            // name or date. The end of the search says there are none.
                            search.loading = films.is_empty();
                            search.arrived = Some(films.into());
                        }
                        ResourceEvent::Failed(kind) => {
                            search.loading = false;
                            search.error = Some(
                                match kind {
                                    FailureKind::Offline => {
                                        "Can't search films. Check your connection."
                                    }
                                    FailureKind::Timeout => {
                                        "Searching films took too long. Try again."
                                    }
                                    _ => "Could not search films. Try again.",
                                }
                                .into(),
                            )
                        }
                    }
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
            }
            let _ = entity.update(cx, |search, cx| {
                search.loading = false;
                search.settle_tab();
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Put the latest results in the grid. A slow addon's can land before cards already on
    /// screen, so they wait while one of those is lifted or zooming, and the page scrolls by
    /// the rows added above a lifted card, or else the focused one, or else the first in view.
    /// Before the grid reaches the top of the window, new films push the others along.
    fn land(&mut self, view: ViewSettings, window: &Window, cx: &mut Context<Self>) {
        if !self.may_land(cx) {
            return;
        }
        let Some(films) = self.arrived.take() else {
            return;
        };
        let grid = Grid::fit(view.column());
        let past = -f32::from(self.scroll.offset().y) - self.grid_top(view.width);
        let anchor = self
            .grid
            .held(window)
            .filter(|index| {
                let y = (index / grid.columns) as f32 * grid.stride() - past;
                y + grid.height() > 0.0 && y < view.height
            })
            .or_else(|| (past > 0.0).then(|| (past / grid.stride()) as usize * grid.columns));
        let moved = anchor
            .and_then(|anchor| rows_moved(&self.grid.films, &films, anchor, grid.columns))
            .unwrap_or(0);
        self.grid.grow(films, cx);
        if moved != 0 {
            let offset = self.scroll.offset();
            let y = f32::from(offset.y) - moved as f32 * grid.stride();
            self.scroll.set_offset(point(offset.x, px(y.min(0.0))));
        }
    }

    /// Whether the cards on screen may move for the results that arrived.
    fn may_land(&self, cx: &Context<Self>) -> bool {
        let settling = self
            .shell
            .upgrade()
            .is_some_and(|shell| shell.read(cx).settling(cx));
        self.grid.is_empty()
            || (!settling
                && !self
                    .arrived
                    .as_ref()
                    .is_some_and(|films| self.grid.lifted_moves(films)))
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
            keyboard: keyboard || self.keyboard,
            reduced,
        }
    }

    /// With the field empty, fill one row of the grid with recent films.
    fn sync_recent(&mut self, view: ViewSettings, cx: &mut Context<Self>) {
        if !view.active {
            self.recent_read = false;
        } else if !self.recent_read
            && let Some(services) = self.state.read(cx).services.clone()
        {
            self.recent = services.recent_films();
            self.recent_read = true;
            self.showing_recent = None;
        }
        if !self.query.is_empty() {
            return;
        }
        // Typing hides them before the search runs.
        let count = if self.input.read(cx).value().is_empty() {
            self.recent.len().min(Grid::fit(view.column()).columns)
        } else {
            0
        };
        if self.showing_recent != Some(count) {
            self.grid.set_films(self.recent[..count].into(), cx);
            self.showing_recent = Some(count);
        }
    }

    fn field_size(width: f32) -> f32 {
        (width * 0.05).clamp(36.0, 52.0)
    }

    fn grid_top(&self, width: f32) -> f32 {
        let under = if self.query.is_empty() { STATUS } else { TABS };
        TOP + Self::field_size(width) * 1.2 + FIELD_PAD + 2.0 + under + GRID_GAP
    }
}

impl GridHost for Search {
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
            if self.query.is_empty() {
                self.focus_field(window, cx);
            } else {
                self.tabs[Tab::Films as usize].focus(window, cx);
            }
        } else if forward && index >= last {
            self.scroll.set_offset(point(px(0.0), px(0.0)));
            let _ = self
                .shell
                .update(cx, |shell, cx| shell.focus_sidebar(window, cx));
        } else {
            let next = if forward { index + 1 } else { index - 1 };
            let y = self.grid_top(view.width) + FilmGrid::row_top(next, col);
            reveal(&self.scroll, y, Grid::fit(col).height(), view.height);
            if let Some(card) = self.grid.focus(next) {
                card.focus(window, cx);
            }
        }
        cx.stop_propagation();
        cx.notify();
    }
    fn hover_card(&mut self, index: usize, window: &Window, cx: &mut Context<Self>) {
        crate::prefetch::hovered(&self.state, &self.grid.films, index, window, cx);
    }
    fn open_film(&mut self, film: FilmDetails, window: &mut Window, cx: &mut Context<Self>) {
        super::home::open_film(&self.state, &self.shell, film, window, cx);
    }
    fn zoom_film(
        &mut self,
        film: FilmDetails,
        card: crate::zoom::CardArt,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        super::home::zoom_film(&self.state, &self.shell, film, card, window, cx);
    }
    fn follow(&mut self, route: Route, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self
            .shell
            .update(cx, |shell, cx| shell.navigate(route, window, cx));
    }
    fn play_film(&mut self, film: FilmDetails, window: &mut Window, cx: &mut Context<Self>) {
        super::home::play_film(&self.state, &self.shell, film, None, window, cx);
    }
}

impl Render for Search {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.settings(window, cx);
        self.sync_recent(view, cx);
        self.land(view, window, cx);
        let theme = view.theme;
        let col = view.column();
        if view.active {
            self.images.update(cx, |images, _| images.begin_frame());
        }
        let focused = self.input.focus_handle(cx).is_focused(window);
        let size = Self::field_size(view.width);
        let field = div()
            .w_full()
            // design-system: the focused field's thicker rule takes this pixel, so text holds still
            .pb(px(FIELD_PAD + if focused { 0.0 } else { 1.0 }))
            .border_b(px(if focused { 2.0 } else { 1.0 }))
            .border_color(if focused { theme.ink } else { theme.ink_muted })
            .flex()
            .items_center()
            .gap(space::LG)
            .child(
                svg()
                    .path("search.svg")
                    .size(px(size * 0.6))
                    .flex_shrink_0()
                    .text_color(if focused { theme.ink } else { theme.ink_muted }),
            )
            .child(
                Input::new(&self.input)
                    .appearance(false)
                    .bordered(false)
                    .focus_bordered(false)
                    .aria_label("Search films, series, cast and crew")
                    .tab_index(if view.active { 0 } else { -1 })
                    .disabled(!view.active)
                    .map(|input| gpui::Styled::h(input, px(size * 1.2)))
                    .flex_1()
                    .p_0()
                    // design-system: the search field's text scales with the window.
                    .text_size(px(size))
                    .weight(FontWeight::MEDIUM)
                    .line_height(relative(1.2))
                    .text_color(theme.ink),
            );
        // The message for no films announces itself.
        let on_people = !self.query.is_empty() && self.tab == Tab::People;
        let spoken = match self.grid.films.len() {
            _ if on_people => self.people.spoken(),
            _ if self.query.is_empty() || self.error.is_some() => String::new(),
            _ if self.loading => "Searching".to_owned(),
            0 => String::new(),
            1 => "1 result".to_owned(),
            count => format!("{count} results"),
        };
        let empty = !self.query.is_empty()
            && !self.loading
            && self.error.is_none()
            && self.grid.films.is_empty();
        let recent = self.query.is_empty() && !self.grid.films.is_empty();
        let under = if self.query.is_empty() {
            div()
                .h(px(20.0))
                .label()
                .text_color(theme.ink_muted)
                .child(if recent { "Recent" } else { "" })
        } else {
            self.tab_row(col.width, view, window, cx)
        };
        let mut section = div()
            .in_column(col)
            .page_ends()
            .child(field)
            .child(div().mt(space::LG).child(under));
        if on_people {
            section = section.child(self.people_tab(view, window, cx));
        } else if let Some(message) = self.error.clone() {
            section = section.child(self.alert(message, "Try again", view, cx));
        } else if empty {
            section = section.child(self.alert(
                format!(
                    "No films or series found for \u{201c}{}\u{201d}.",
                    self.query
                ),
                "Clear search",
                view,
                cx,
            ));
        } else if self.loading && self.grid.films.is_empty() {
            section = section.child(self.loader(view));
        } else if !self.query.is_empty() || recent {
            let top = -f32::from(self.scroll.offset().y);
            let offset = self.grid_top(view.width) - top;
            let services = self.state.read(cx).services.clone();
            let images = self.images.clone();
            self.grid.quiet = self.state.read(cx).catalog.quiet.clone();
            self.grid.sync_rating();
            section = section.child(
                self.grid
                    .render_rows(
                        offset,
                        self.loading,
                        view,
                        &images,
                        services.as_ref(),
                        window,
                        cx,
                    )
                    .mt(px(GRID_GAP)),
            );
        }
        if view.active {
            self.images
                .update(cx, |images, cx| images.finish_frame(window, cx));
        }
        if self.loading
            || (on_people && self.people.waiting())
            // A card just settled back, so what waited for it can land.
            || (self.arrived.is_some() && self.may_land(cx))
            || self.grid.moving(view.reduced)
            || (!view.reduced && view.active && self.images.read(cx).moving())
        {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
            window.request_animation_frame();
        } else if self.grid.trailer_playing() {
            self.trailer_pacer
                .wake(window, cx, |view: &mut Self| &mut view.trailer_pacer);
        }
        div()
            .id(("search-scroll", self.id))
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .on_scroll(cx.listener(|_, _, _, cx| cx.notify()))
            .capture_key_down(cx.listener(|search, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape"
                    && (!search.query.is_empty() || !search.input.read(cx).value().is_empty())
                {
                    search.clear(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(crate::theme::keep_focus_in_view(&self.scroll, section))
            .child(crate::home_layout::footer())
            .child(crate::a11y::status("search-status", spoken))
    }
}

/// Whether pressing Enter on `value` should search: new words, nothing asked yet, or a failure
/// to retry. The same words that are loading or showing results stay as they are.
fn needs_search(value: &str, query: &str, asked: bool, failed: bool) -> bool {
    value != query || !asked || failed
}

impl Search {
    fn loader(&self, view: ViewSettings) -> gpui::Div {
        div()
            .pt(space::X4L)
            .flex()
            .justify_center()
            .child(crate::cascade_loader::render(
                self.loading_since.elapsed().as_secs_f32(),
                view.reduced,
                view.theme.ink_muted,
                0.4,
            ))
    }

    fn alert(
        &self,
        message: String,
        label: &'static str,
        view: ViewSettings,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        EmptyState {
            message,
            label,
            theme: view.theme,
            focus: &self.retry,
            active: view.active,
            keyboard: view.keyboard,
        }
        .render(cx.listener(move |search, _, window, cx| {
            if label == "Clear search" {
                search.clear(window, cx);
            } else if search.tab == Tab::People {
                search.load_people(cx);
            } else {
                search.load(cx);
            }
        }))
    }
}

#[cfg(test)]
mod enter_tests {
    use super::needs_search;

    #[test]
    fn enter_on_the_same_words_keeps_the_results() {
        assert!(!needs_search("fatherland", "fatherland", true, false));
        assert!(needs_search("fatherland", "fatherland", true, true));
        assert!(needs_search("fatherland", "fatherland", false, false));
        assert!(needs_search("father", "fatherland", true, false));
    }
}
