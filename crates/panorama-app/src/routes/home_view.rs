use super::lineup::lineup;
use super::*;
use crate::theme::Place;
use crate::theme::space;
use crate::{
    continue_row::ContinueRow,
    hero::{self, HeroState},
};
use gpui::{Div, Render, div};

/// Shown for the run in which Panorama replaced a damaged database with an empty one.
const STORAGE_RESET: &str = "Panorama's saved data was damaged, so it started fresh. Sign in again to bring back your library and Continue Watching.";

impl Home {
    fn first_viewport(
        &mut self,
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let signed_in = self.signed_in(cx);
        let cards = self.state.read(cx).continue_watching.read(cx).cards();
        let quiet = self.state.read(cx).catalog.quiet.clone();
        self.grid.quiet = quiet.clone();
        self.row.quiet = quiet;
        let films = self.grid.films.clone();
        let lineup = lineup(signed_in, &cards, &films);
        self.row.sync(lineup.row.len(), cx);
        let row_height = (!lineup.row.is_empty()).then(|| ContinueRow::height(view));
        self.fold = hero::fold(view, row_height);
        let fold = self.fold;
        let hero_height = hero::height(view);
        // The artwork fades out just behind the Continue heading.
        let art_height = hero_height + hero::ROW_GAP / 2.0;
        let top = hero::scrolled(&self.scroll);
        let visible = view.active && top < fold;
        let film = lineup.hero.map(|hero| hero.film().clone());
        self.track_saved(film.as_ref().map(|film| film.id.as_str()), cx);

        let art = film.as_ref().and_then(|film| {
            let (image, poster, _) =
                self.artwork(film, (view.width, art_height), visible, window, cx);
            image.map(|image| (image, poster))
        });
        let services = self.state.read(cx).services.clone();
        // Plays once each time Home shows the hero, as the film page's banner does, and stops
        // once the hero scrolls out of sight or the film changes.
        let trailer = match &film {
            Some(film) => {
                self.hero_trailer.sync(
                    film.kind,
                    &film.id,
                    (view.width, art_height),
                    visible,
                    view.reduced,
                    services.as_ref(),
                    window,
                    cx,
                    |home: &mut Self| &mut home.hero_trailer,
                );
                self.hero_trailer
                    .layer((view.width, art_height), 1.0, view.reduced)
            }
            None => None,
        };
        let logo_url = film
            .as_ref()
            .and_then(|film| film.logo.clone())
            .filter(|url| {
                !self.images.update(cx, |images, _| {
                    images.failed(url.as_str(), hero::LOGO, window.scale_factor())
                })
            });
        let logo = logo_url.as_ref().filter(|_| visible).and_then(|url| {
            let services = services.clone()?;
            self.images.update(cx, |images, cx| {
                images.request(url.as_str(), hero::LOGO, &services, window, cx)
            })
        });
        let mut content = div().absolute().inset_0().flex().flex_col();
        if let Some(featured) = lineup.hero {
            let state = HeroState {
                logo_pending: logo_url.is_some() && logo.is_none(),
                logo,
                signed_in,
                together: self.state.read(cx).active_party().is_none(),
                saved: self.saved,
                saving: self.save_task.is_some(),
            };
            let block = hero::render(featured, state, &self.hero, view, window, cx)
                .at_column(view.column());
            content = content.child(
                div()
                    .h(px(hero_height))
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .justify_end()
                    .pb(px(hero::ROW_GAP))
                    .child(block),
            );
        } else {
            content = content.child(div().h(px(hero_height)).flex_shrink_0());
        }
        if row_height.is_some() {
            content = content.child(self.row.render(
                lineup.row,
                view,
                &self.images,
                services.as_ref(),
                visible,
                window,
                cx,
            ));
        }
        div()
            .id("featured-film")
            .relative()
            .w_full()
            .h(px(fold))
            .flex_shrink_0()
            .overflow_hidden()
            .aria_label("Featured film")
            .child(
                div()
                    .absolute()
                    // The art scrolls with the hero at half speed, falling behind the words.
                    .top(px(top - hero::parallax(top, view.reduced)))
                    .left_0()
                    .w_full()
                    .h(px(art_height))
                    .child(hero::backdrop(art, (view.width, art_height), view.reduced))
                    // Under the scrims like the still.
                    .children(trailer)
                    .child(hero::scrims(view.theme, view.column(), view.width)),
            )
            // The lagging art reaches past the hero's clipped bottom edge; this fades it out
            // above that edge, behind the Continue row.
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(hero::ROW_GAP * 3.0))
                    .child(crate::theme::scrim::scrim(
                        view.theme,
                        crate::theme::scrim::Edge::Bottom,
                        gpui::relative(1.0),
                        1.0,
                    )),
            )
            .child(content)
    }
    fn grid(&mut self, view: ViewSettings, window: &Window, cx: &mut Context<Self>) -> Div {
        let skeletons = self.state.read(cx).catalog.loading;
        let top = -f32::from(self.scroll.offset().y);
        let origin = self.fold;
        let opacity =
            self.switcher
                .grid_opacity(self.grid.films.is_empty(), Instant::now(), view.reduced);
        let offset = origin + self.lead(cx) - top;
        let services = self.state.read(cx).services.clone();
        let images = self.images.clone();
        let switcher = self.switcher_visible(cx);
        self.grid.sync_rating();
        self.grid
            .render_rows(
                offset,
                skeletons,
                view,
                &images,
                services.as_ref(),
                window,
                cx,
            )
            .when(!switcher, |rows| rows.mt(space::XXL))
            .opacity(opacity)
    }
}
impl Render for Home {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self._watch_focus.is_none() {
            self._watch_focus =
                Some(cx.on_focus(&self.hero.primary, window, |home, window, cx| {
                    if -f32::from(home.scroll.offset().y) > 0.0 {
                        home.scroll.set_offset(point(px(0.0), px(0.0)));
                        home.tick(window, cx);
                        cx.notify();
                    }
                }));
        }
        let view = self.settings(window, cx);
        self.advance_swap(view.reduced, cx);
        if view.active {
            self.images.update(cx, |images, _| images.begin_frame());
        } else {
            self.images.update(cx, |images, _| images.cancel());
        }
        let first = self.first_viewport(view, window, cx);
        let state = self.state.read(cx);
        let runtime_error = state.runtime_error.clone();
        let runtime_problem = state.playback.runtime_problem;
        let storage_reset = state
            .services
            .as_ref()
            .is_some_and(|services| services.storage_reset);
        let error = state.catalog.error.clone();
        let empty = state.catalog.page.is_some() && self.grid.films.is_empty();
        let more = state.catalog.page.as_ref().is_some_and(|p| p.has_more);
        let fetching = state.catalog.loading_more;
        let failed = error.is_some();
        let mut section = div()
            .in_column(view.column())
            .pb(crate::theme::layout::PAGE_END)
            .relative()
            .children(fetching.then(|| crate::film_grid::loading_more(view)));
        if self.switcher_visible(cx) {
            section = section.child(self.catalog_row(view, window, cx));
        }
        if storage_reset {
            section = section.child(crate::ui::empty_state::notice(STORAGE_RESET, view.theme));
        }
        if let Some(problem) = runtime_problem {
            section = section.child(crate::ui::empty_state::notice(
                problem.message(),
                view.theme,
            ));
        }
        if let Some(message) = runtime_error {
            section = section.child(self.alert(message, "Reload Panorama", view));
        }
        if let Some(message) = error {
            section = section.child(self.alert(message, "Try again", view));
        }
        if empty {
            section = section.child(self.alert(
                "No popular films are available right now.".into(),
                "Refresh catalog",
                view,
            ));
        }
        if !self.grid.films.is_empty() || self.state.read(cx).catalog.loading {
            section = section.child(self.grid(view, window, cx));
        }
        // A failed page shows its alert instead of retrying on every frame.
        if more
            && !fetching
            && !failed
            && view.active
            && crate::film_grid::near_end(&self.scroll, view.height)
        {
            let state = self.state.clone();
            cx.on_next_frame(window, move |_, _, cx| {
                state.update(cx, |state, cx| state.load(true, cx))
            });
        }
        if view.active {
            self.images
                .update(cx, |images, cx| images.finish_frame(window, cx));
        }
        let reasons = [
            (
                "switcher",
                self.switcher.moving(Instant::now(), view.reduced),
            ),
            ("images", !view.reduced && self.images.read(cx).moving()),
            ("grid", self.grid.moving(view.reduced)),
            ("row", self.row.moving(view.reduced)),
            ("trailer", self.hero_trailer.moving(view.reduced)),
            ("loading", self.state.read(cx).catalog.loading),
            (
                "debug",
                self.args.bench_scroll
                    || self.debug_step < self.args.scroll.len()
                    || self.args.focus_first_card && !self.debug_focus,
            ),
        ];
        let changing = reasons.iter().any(|(_, held)| *held);
        crate::debug::frames::note("home", &reasons);
        if changing {
            cx.on_next_frame(window, |home, window, cx| {
                home.tick(window, cx);
                cx.notify();
            });
            window.request_animation_frame();
        } else if self.grid.trailer_playing() || self.hero_trailer.playing() {
            self.trailer_pacer
                .wake(window, cx, |home: &mut Self| &mut home.trailer_pacer);
        }
        div()
            .id("home-scroll")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            // Sideways swipes belong to the Continue row; without this the page turns them
            // into vertical scrolling.
            .restrict_scroll_to_axis()
            .on_scroll(cx.listener(|_, _, window, cx| {
                cx.on_next_frame(window, |home, window, cx| home.tick(window, cx));
                // request_animation_frame panics outside render; notify schedules the frame instead.
                cx.notify();
            }))
            .child(first)
            .child(section)
            .child(crate::home_layout::footer())
    }
}
