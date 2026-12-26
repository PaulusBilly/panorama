//! Someone's page: their portrait, what they do, a short biography, and their films.
use crate::a11y::Spoken;
use crate::{
    app::AppShell,
    app_state::AppState,
    args::Args,
    button::{Button, Icon},
    film_grid::{FilmGrid, GridHost, reveal},
    filmography::{self, Filmography},
    grid_page::{self, Top},
    home_layout::{Grid, ViewSettings},
    image_cache::ImageCache,
    router::{Destination, Route},
    theme::{Place, Typography, space, typography::display},
    ui::{browse_title, empty_state::EmptyState, portrait::portrait, section_header},
    zoom::CardArt,
};
use gpui::{
    Context, Div, Entity, FocusHandle, ScrollHandle, Subscription, Task, WeakEntity, Window, div,
    point, prelude::*, px,
};
use panorama_core::addons::{FailureKind, FilmDetails};

/// The portrait's side: a film card's width, less where the column holds only two.
const PORTRAIT: (f32, f32) = (240.0, 360.0);
const BACK: f32 = crate::button::Size::Regular.height();
const BACK_TOP: f32 = crate::sidebar::LOGO_CENTER - BACK * 0.5;
/// Longest line of the biography that still reads easily.
const BIOGRAPHY_WIDTH: f32 = 620.0;
const BIOGRAPHY_LINES: usize = 8;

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
    trailer_pacer: crate::trailer_preview::TrailerPacer,
    top: Top,
    scroll: ScrollHandle,
    images: Entity<ImageCache>,
    back: FocusHandle,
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

/// The roles a page lists: TMDB's, else the one the person was clicked in, as TMDB would word it.
fn roles(known: Option<&[String]>, clicked: Option<&str>) -> Vec<String> {
    if let Some(known) = known.filter(|known| !known.is_empty()) {
        return known.to_vec();
    }
    let mut roles: Vec<String> = vec![];
    for role in clicked.unwrap_or_default().split(", ") {
        let role = match role {
            "" => continue,
            "Cast" => "Actor",
            "Screenplay" | "Writer" => "Screenwriter",
            role => role,
        };
        if !roles.iter().any(|had| had == role) {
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
                person.grid.set_films(of.read(cx).films.clone(), cx);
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
            trailer_pacer: Default::default(),
            top: Top::default(),
            scroll: ScrollHandle::new(),
            images,
            back: cx.focus_handle(),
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
        let side = (col.width * 0.28).clamp(PORTRAIT.0, PORTRAIT.1).round();
        let services = self.state.read(cx).services.clone();
        let (profile, sent) = {
            let of = self.of.read(cx);
            (of.profile.clone(), of.photo.clone())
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
        let roles = roles(known, self.role.as_deref());
        let title = display(view.width);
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
            .gap(space::XXL)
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
                    .children(profile.and_then(|person| person.biography).map(|text| {
                        div()
                            .id("person-biography")
                            .spoken(text.clone())
                            .mt(space::XL)
                            .max_w(px(BIOGRAPHY_WIDTH))
                            .prose()
                            .text_color(theme.ink)
                            .line_clamp(BIOGRAPHY_LINES)
                            .child(text)
                    })),
            )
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
        filmography::warm(&self.of, index, cx);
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
            if panorama_core::credits::fold_name(name)
                == panorama_core::credits::fold_name(&self.name));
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
            .child(section_header::section(
                browse_title("Films & Series"),
                None,
            ))
            .child(div().h(space::LG))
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
}
