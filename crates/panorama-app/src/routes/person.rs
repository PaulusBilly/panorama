//! Someone's page: their portrait, what they do, a short biography, and their films.
use crate::a11y::Spoken;
use crate::{
    app::AppShell,
    app_state::AppState,
    args::Args,
    button::{Button, Icon},
    film_grid::{FilmGrid, GridHost, reveal},
    filmography::{self, Filmography},
    grid_page::{self, Grouped, Top},
    home_layout::{Grid, ViewSettings},
    image_cache::ImageCache,
    router::{Destination, Route},
    theme::{
        Place, Theme, Typography, focus_ring, space,
        typography::{BODY, display},
    },
    ui::{browse_title, empty_state::EmptyState, portrait::portrait, section_header, text_link},
    zoom::CardArt,
};
use gpui::{
    Context, Div, Entity, FocusHandle, ScrollHandle, Subscription, Task, WeakEntity, Window, div,
    point, prelude::*, px, relative,
};
use panorama_core::{
    addons::{FailureKind, FilmDetails},
    credits::fold_name,
};

/// The portrait's side at its narrowest and widest, and its share of the column between them.
const PORTRAIT: (f32, f32) = (198.0, 270.0);
const PORTRAIT_SHARE: f32 = 0.208;
/// The window width past which the name stops growing, at 36: quieter than a film's title.
const NAME_GROWS_TO: f32 = 1125.0;
const BACK: f32 = crate::button::Size::Regular.height();
const BACK_TOP: f32 = crate::sidebar::LOGO_CENTER - BACK * 0.5;
/// Longest line of the biography that still reads easily.
const BIOGRAPHY_WIDTH: f32 = 620.0;
/// Lines of the biography before "Read more".
const BIOGRAPHY_LINES: usize = 4;
/// A biography shorter than this fits in them.
const BIOGRAPHY_FITS: usize = 340;

pub struct Person {
    shell: WeakEntity<AppShell>,
    state: Entity<AppState>,
    /// History entry.
    id: u64,
    name: String,
    role: Option<String>,
    of: Entity<Filmography>,
    opening: Option<Task<()>>,
    grid: FilmGrid,
    /// Films found, waiting to go in the grid.
    arrived: Option<Grouped>,
    /// The whole biography shows.
    expanded: bool,
    trailer_pacer: crate::trailer_preview::TrailerPacer,
    top: Top,
    scroll: ScrollHandle,
    images: Entity<ImageCache>,
    back: FocusHandle,
    more: FocusHandle,
    retry: FocusHandle,
    _of: Subscription,
    _images: Subscription,
    _state: Subscription,
    _shell: Option<Subscription>,
}

/// What a page with no films says, and its way out: a search that failed proves nothing.
fn no_films(name: &str, failure: Option<FailureKind>) -> (String, &'static str) {
    match failure {
        None => (format!("Your addons list nothing with {name}."), "Go back"),
        Some(kind) => (search_error(name, kind), "Try again"),
    }
}

/// What a failed addon search says, whether or not some films were already loaded.
fn search_error(name: &str, failure: FailureKind) -> String {
    match failure {
        FailureKind::Offline => {
            format!("Can't search your addons for {name}. Check your connection.")
        }
        FailureKind::Timeout => {
            format!("Searching your addons for {name} took too long. Try again.")
        }
        _ => format!("Could not search your addons for {name}. Try again."),
    }
}

/// Whether the section should show an error/empty prompt under (or in place of) the grid.
fn prompt(
    name: &str,
    loading: bool,
    has_films: bool,
    failure: Option<FailureKind>,
) -> Option<(String, &'static str, bool)> {
    if loading {
        return None;
    }
    if has_films {
        return failure.map(|kind| (search_error(name, kind), "Try again", true));
    }
    let (message, label) = no_films(name, failure);
    Some((message, label, failure.is_some()))
}

/// The roles a page lists: TMDB's, else the one the person was clicked in, as TMDB would word it,
/// and whether the `films` found credit them as director or in the cast.
fn roles(
    known: Option<&[String]>,
    clicked: Option<&str>,
    name: &str,
    films: &[FilmDetails],
) -> Vec<String> {
    if let Some(known) = known.filter(|known| !known.is_empty()) {
        return known.to_vec();
    }
    let mut roles: Vec<String> = vec![];
    for role in clicked.unwrap_or_default().split(", ") {
        let role = filmography::role_name(role);
        if !role.is_empty() && !roles.iter().any(|had| had == role) {
            roles.push(role.into());
        }
    }
    let person = fold_name(name);
    let named = |names: &[String]| names.iter().any(|name| fold_name(name) == person);
    for (role, credited) in [
        ("Director", films.iter().any(|film| named(&film.director))),
        ("Actor", films.iter().any(|film| named(&film.cast))),
    ] {
        if credited && !roles.iter().any(|had| had == role) {
            roles.push(role.into());
        }
    }
    roles
}

impl Person {
    pub fn new(
        shell: WeakEntity<AppShell>,
        state: Entity<AppState>,
        args: Args,
        id: u64,
        name: String,
        role: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let images = state.read(cx).images.clone();
        let of = {
            let (name, state) = (name.clone(), state.clone());
            cx.new(|cx| Filmography::new(name, false, state, cx))
        };
        Self {
            _of: cx.observe(&of, |person, of, cx| {
                let of = of.read(cx);
                let known = of.profile.as_ref().map(|profile| profile.roles.as_slice());
                let order = roles(known, person.role.as_deref(), &person.name, &of.films);
                let (films, sections) = filmography::by_role(&of.films, &of.did, &order);
                let shown = *person.grid.films == *films && *person.grid.sections == *sections;
                person.arrived = (!shown).then_some((films, sections));
                cx.notify();
            }),
            _images: cx.observe(&images, |_, _, cx| cx.notify()),
            _state: cx.observe(&state, |_, _, cx| cx.notify()),
            _shell: shell.upgrade().map(|shell| {
                cx.observe(&shell, |person: &mut Self, shell, cx| {
                    let current = shell.read(cx).is_current(person.id);
                    filmography::cancel_if_left(&mut person.opening, current);
                    cx.notify();
                })
            }),
            shell,
            state,
            id,
            name,
            role,
            of,
            opening: None,
            grid: FilmGrid::new(args.hover_first_card, cx),
            arrived: None,
            expanded: false,
            trailer_pacer: Default::default(),
            top: Top::default(),
            scroll: ScrollHandle::new(),
            images,
            back: cx.focus_handle(),
            more: cx.focus_handle(),
            retry: cx.focus_handle(),
        }
    }

    fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entry = self.id;
        let _ = self.shell.update(cx, |shell, cx| {
            shell.back(window, cx);
            if shell.is_current(entry) {
                shell.go(Destination::Home, window, cx);
            }
        });
    }

    fn header(&self, view: ViewSettings, window: &Window, cx: &mut Context<Self>) -> Div {
        let theme = view.theme;
        let col = view.column();
        let side = (col.width * PORTRAIT_SHARE)
            .clamp(PORTRAIT.0, PORTRAIT.1)
            .round();
        let services = self.state.read(cx).services.clone();
        let (profile, sent, pending) = {
            let of = self.of.read(cx);
            (of.profile.clone(), of.photo.clone(), of.profile_pending())
        };
        let photo = super::explore::directors::photo(
            &self.name,
            sent.as_ref(),
            side,
            &self.images,
            services.as_ref(),
            view,
            window,
            cx,
        );
        let name = profile
            .as_ref()
            .map_or(self.name.as_str(), |person| &person.name);
        let known = profile.as_ref().map(|person| person.roles.as_slice());
        let roles = roles(known, self.role.as_deref(), &self.name, &self.grid.films);
        let title = display(view.width.min(NAME_GROWS_TO));
        let biography = match profile.as_ref().and_then(|person| person.biography.clone()) {
            Some(text) => Some(self.biography(text, view, window, cx)),
            None => (pending && profile.is_none()).then(|| coming(theme)),
        };
        let mut line = div()
            .id("person-roles")
            .spoken(roles.join(", "))
            .mt(space::MD)
            .flex()
            .flex_wrap()
            .items_center()
            .gap(space::SM)
            .label()
            .text_color(theme.ink_muted);
        for (index, role) in roles.iter().enumerate() {
            line = line
                .when(index > 0, |line| {
                    line.child(div().w(px(1.0)).h(px(12.0)).bg(theme.input_border))
                })
                .child(browse_title(role));
        }
        div()
            .flex()
            .items_start()
            .gap(space::XL)
            .child(portrait(name, photo, (side, side), title))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        title
                            .apply(div())
                            .id("person-name")
                            .titled(name.to_owned(), 1)
                            .text_color(theme.ink)
                            .line_clamp(3)
                            .child(browse_title(name)),
                    )
                    .when(!roles.is_empty(), |column| column.child(line))
                    .children(biography),
            )
    }

    /// The first lines of `text`, and the rest on request.
    fn biography(
        &self,
        text: String,
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = view.theme;
        let long = text.chars().count() > BIOGRAPHY_FITS;
        let label = if self.expanded {
            "Show less"
        } else {
            "Read more"
        };
        let more = long.then(|| {
            focus_ring(
                text_link("person-more", label, label)
                    .aria_expanded(self.expanded)
                    .label()
                    .text_color(theme.ink_muted)
                    .on_click(cx.listener(|person, _, _, cx| {
                        person.expanded = !person.expanded;
                        cx.notify();
                    })),
                &self.more,
                theme,
                view.active,
                view.keyboard,
                0.0,
                window,
            )
        });
        div()
            .mt(space::LG)
            .max_w(px(BIOGRAPHY_WIDTH))
            .flex()
            .flex_col()
            .items_start()
            .gap(space::SM)
            .child(
                div()
                    .id("person-biography")
                    .spoken(text.clone())
                    .w_full()
                    .body()
                    .text_color(theme.ink)
                    .when(long && !self.expanded, |text| {
                        text.line_clamp(BIOGRAPHY_LINES).text_ellipsis()
                    })
                    .child(text),
            )
            .children(more)
    }

    /// Runs `then` once `film` has an id addons know, unless the page was left meanwhile.
    fn open_with(
        &mut self,
        film: FilmDetails,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, FilmDetails, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let of = self.of.clone();
        self.opening = filmography::with_addon_id(
            self,
            &of,
            film,
            window,
            cx,
            move |person, film, window, cx| {
                let current = person
                    .shell
                    .upgrade()
                    .is_some_and(|shell| shell.read(cx).is_current(person.id));
                cx.notify();
                if filmography::resolved(&mut person.opening, current) {
                    then(person, film, window, cx);
                }
            },
        );
    }
}

/// Bars where the biography will be, while TMDB is asked.
fn coming(theme: Theme) -> Div {
    let line = BODY.size * BODY.line_height;
    div()
        .mt(space::LG)
        .w_full()
        .max_w(px(BIOGRAPHY_WIDTH))
        .children([1.0, 0.94, 0.6].map(|share| {
            div().h(px(line)).flex().items_center().child(
                div()
                    .w(relative(share))
                    .h(relative(0.5))
                    .bg(theme.surface_strong),
            )
        }))
}

impl GridHost for Person {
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
        let view = grid_page::settings(&self.shell, self.id, window, cx);
        let col = view.column();
        let last = self.grid.len().saturating_sub(1);
        if !forward && index == 0 {
            self.scroll.set_offset(point(px(0.0), px(0.0)));
            self.back.focus(window, cx);
        } else if forward && index >= last {
            self.scroll.set_offset(point(px(0.0), px(0.0)));
            let _ = self
                .shell
                .update(cx, |shell, cx| shell.focus_sidebar(window, cx));
        } else {
            let next = if forward { index + 1 } else { index - 1 };
            let y = self.top.content() + self.grid.card_top(next, col);
            reveal(&self.scroll, y, Grid::fit(col).height(), view.height);
            if let Some(card) = self.grid.focus(next) {
                card.focus(window, cx);
            }
        }
        cx.stop_propagation();
        cx.notify();
    }
    fn hover_card(&mut self, index: usize, window: &Window, cx: &mut Context<Self>) {
        if let Some(film) = self.grid.films.get(index) {
            filmography::warm(&self.of, film, cx);
        }
        crate::prefetch::hovered(&self.state, &self.grid.films, index, window, cx);
    }
    fn open_film(&mut self, film: FilmDetails, window: &mut Window, cx: &mut Context<Self>) {
        self.open_with(film, window, cx, |person, film, window, cx| {
            super::home::open_film(&person.state, &person.shell, film, window, cx);
        });
    }
    fn zoom_film(
        &mut self,
        film: FilmDetails,
        mut card: CardArt,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_with(film, window, cx, |person, film, window, cx| {
            card.film.id.clone_from(&film.id);
            super::home::zoom_film(&person.state, &person.shell, film, card, window, cx);
        });
    }
    fn follow(&mut self, route: Route, window: &mut Window, cx: &mut Context<Self>) {
        // A card of theirs names them; it leads to the page already open.
        let here = matches!(&route, Route::Person { name, .. }
            if fold_name(name) == fold_name(&self.name));
        if here {
            self.scroll.set_offset(point(px(0.0), px(0.0)));
            cx.notify();
            return;
        }
        let _ = self
            .shell
            .update(cx, |shell, cx| shell.navigate(route, window, cx));
    }
    fn play_film(&mut self, film: FilmDetails, window: &mut Window, cx: &mut Context<Self>) {
        self.open_with(film, window, cx, |person, film, window, cx| {
            super::home::play_film(&person.state, &person.shell, film, None, window, cx);
        });
    }
}

impl Render for Person {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = grid_page::settings(&self.shell, self.id, window, cx);
        let theme = view.theme;
        let col = view.column();
        if view.active {
            self.images.update(cx, |images, _| images.begin_frame());
        }
        grid_page::land_sections(
            &mut self.grid,
            &mut self.arrived,
            (&self.top, &self.scroll),
            view,
            window,
            cx,
        );
        let loading = self.of.read(cx).loading();
        let back = Button::round("person-back", Icon::ArrowLeft, "Back")
            .focus(&self.back, view.keyboard)
            .tab_stop(view.active)
            .on_click(cx.listener(|person, _, window, cx| person.leave(window, cx)));
        let mut section = div()
            .in_column(col)
            .relative()
            .page_ends()
            // Level with the logo, where a film's and a festival's back button sit.
            .child(div().absolute().top(px(BACK_TOP)).left_0().child(back))
            // design-system: a section's space under the back button
            .pt(px(BACK_TOP + BACK + space::px(space::XL)))
            .child(self.header(view, window, cx))
            // Clear of the portrait, which stands taller than the words beside it.
            .child(div().h(space::X4L))
            // Until there are films, whose roles are their headings.
            .when(self.grid.is_empty(), |section| {
                section
                    .child(section_header::section(browse_title("Films & Series"), None).mt_0())
                    .child(div().h(space::XL))
            })
            .child(self.top.marker(&self.scroll));
        let has_films = !self.grid.is_empty();
        if loading || has_films {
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
        if let Some((message, label, retry)) =
            prompt(&self.name, loading, has_films, self.of.read(cx).failure)
        {
            section = section.child(
                EmptyState {
                    message,
                    label,
                    theme,
                    focus: &self.retry,
                    active: view.active,
                    keyboard: view.keyboard,
                }
                .render(cx.listener(move |person, _, window, cx| {
                    if retry {
                        person.of.update(cx, |of, cx| of.retry(cx));
                    } else {
                        person.leave(window, cx);
                    }
                })),
            );
        }
        if view.active {
            self.images
                .update(cx, |images, cx| images.finish_frame(window, cx));
        }
        if self.grid.moving(view.reduced)
            || (!view.reduced && view.active && self.images.read(cx).moving())
        {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
            window.request_animation_frame();
        } else if self.grid.trailer_playing() {
            self.trailer_pacer
                .wake(window, cx, |view: &mut Self| &mut view.trailer_pacer);
        }
        let status = match (self.opening.is_some(), loading) {
            (true, _) => "Finding this film in your addons",
            (false, true) => "Loading films",
            _ => "",
        };
        div()
            .id(("person-scroll", self.id))
            .size_full()
            .overflow_y_scroll()
            .restrict_scroll_to_axis()
            .track_scroll(&self.scroll)
            .on_scroll(cx.listener(|_, _, _, cx| cx.notify()))
            .bg(theme.canvas)
            .text_color(theme.ink)
            .child(crate::theme::keep_focus_in_view(&self.scroll, section))
            .child(crate::home_layout::footer())
            .child(crate::a11y::status("person-status", status.into()))
    }
}

#[cfg(test)]
mod tests {
    use super::{FailureKind, no_films, prompt, roles};

    #[test]
    fn a_failed_search_is_not_an_empty_one() {
        let (empty, leave) = no_films("Varda", None);
        assert_eq!(leave, "Go back");
        for kind in [
            FailureKind::Offline,
            FailureKind::Timeout,
            FailureKind::Network,
        ] {
            let (message, retry) = no_films("Varda", Some(kind));
            assert_eq!(retry, "Try again");
            assert_ne!(message, empty);
        }
        assert!(prompt("Varda", false, true, None).is_none());
        let (_, label, retry) = prompt("Varda", false, true, Some(FailureKind::Offline))
            .expect("partial films still show the failed addon search");
        assert_eq!(label, "Try again");
        assert!(retry);
    }

    #[test]
    fn the_role_clicked_stands_in_until_tmdb_answers() {
        let roles = |known, clicked| roles(known, clicked, "Varda", &[]);
        assert_eq!(roles(None, Some("Cast")), ["Actor"]);
        assert_eq!(
            roles(None, Some("Director, Screenplay, Writer")),
            ["Director", "Screenwriter"]
        );
        assert!(roles(None, None).is_empty());
        let known = ["Producer".to_owned()];
        assert_eq!(roles(Some(&known), Some("Cast")), ["Producer"]);
        assert_eq!(roles(Some(&[]), Some("Cast")), ["Actor"]);
    }

    #[test]
    fn films_say_what_someone_does_when_tmdb_cannot() {
        let mut film = crate::fixtures::films().remove(0);
        film.director = vec!["Agnès Varda".into()];
        film.cast = vec!["Agnes Varda".into()];
        let films = [film];
        let roles = |clicked| roles(None, clicked, "Agnès Varda", &films);
        assert_eq!(roles(None), ["Director", "Actor"]);
        assert_eq!(roles(Some("Cast")), ["Actor", "Director"], "clicked first");
    }
}
